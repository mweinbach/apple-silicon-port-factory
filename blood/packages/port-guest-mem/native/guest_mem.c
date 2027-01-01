#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "guest_mem.h"

#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#include <dlfcn.h>
#include <libkern/OSCacheControl.h>
#include <mach-o/dyld.h>
#include <mach/mach_init.h>
#include <mach/mach_port.h>
#include <mach/task.h>
#include <mach/task_info.h>
#include <mach/vm_inherit.h>
#include <mach/vm_map.h>
#include <mach/vm_prot.h>
#include <mach/vm_region.h>
#include <mach/vm_statistics.h>
#if TARGET_OS_OSX
#include <crt_externs.h>
#include <mach/mach_vm.h>
#endif
#include <sys/event.h>
#include <sys/sysctl.h>
#include <sys/ucontext.h>
#include <time.h>
#endif

#if !defined(MAP_ANON) && defined(MAP_ANONYMOUS)
#define MAP_ANON MAP_ANONYMOUS
#endif

_Static_assert(sizeof(void *) == sizeof(uint64_t), "LP64 target required");
_Static_assert(sizeof(uintptr_t) == sizeof(uint64_t), "64-bit uintptr_t required");
_Static_assert(_Alignof(_Atomic uint8_t) == 1, "_Atomic uint8_t align");
_Static_assert(_Alignof(_Atomic uint16_t) == 2, "_Atomic uint16_t align");
_Static_assert(_Alignof(_Atomic uint32_t) == 4, "_Atomic uint32_t align");
_Static_assert(_Alignof(_Atomic uint64_t) == 8, "_Atomic uint64_t align");
_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "lock-free 32-bit atomics required for signal safety");
_Static_assert(ATOMIC_POINTER_LOCK_FREE == 2, "lock-free pointer atomics required for signal safety");
_Static_assert(sizeof(aspf_call_frame_t) == 0xC0, "aspf_call_frame_t size");
_Static_assert(_Alignof(aspf_call_frame_t) == 16, "aspf_call_frame_t align");
_Static_assert(offsetof(aspf_call_frame_t, gpr) == 0x00, "call_frame.gpr offset");
_Static_assert(offsetof(aspf_call_frame_t, xmm) == 0x40, "call_frame.xmm offset");
_Static_assert(offsetof(aspf_call_frame_t, stack_args) == 0x80, "call_frame.stack_args offset");
_Static_assert(_Alignof(aspf_anchor_t) == 16, "aspf_anchor_t align");
_Static_assert(sizeof(aspf_anchor_t) >= 21u * sizeof(uint64_t), "aspf_anchor_t size");
_Static_assert(ASPF_CPU_FEAT_ECV == 2u, "ASPF_CPU_FEAT_ECV bit matches arm64_trampoline.S");

#if defined(__APPLE__) && defined(__aarch64__)
_Static_assert(_Alignof(struct __darwin_arm_thread_state64) >= _Alignof(uint64_t), "ss align");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __x) == 0, "ss.__x offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __fp) == 29u * 8u, "ss.__fp offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __lr) == 30u * 8u, "ss.__lr offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __sp) == 31u * 8u, "ss.__sp offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __pc) == 32u * 8u, "ss.__pc offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __cpsr) == 0x108u, "ss.__cpsr offset");
_Static_assert(sizeof(((struct __darwin_arm_thread_state64 *)0)->__cpsr) == sizeof(uint32_t), "ss.__cpsr size");
_Static_assert(offsetof(struct __darwin_arm_neon_state64, __v) == 0, "ns.__v offset");
_Static_assert(offsetof(struct __darwin_arm_neon_state64, __v[16]) == 256u, "ns.__v[16] offset");
_Static_assert(sizeof(((struct __darwin_arm_neon_state64 *)0)->__v) == 512u, "ns.__v size");
#endif

// ---------------------------------------------------------------------------
// 1. Unaligned raw-VA reads, writes, and bulk operations
// ---------------------------------------------------------------------------
uint8_t aspf_mem_rd_u8(uint64_t addr) {
    uint8_t v = 0;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint16_t aspf_mem_rd_u16(uint64_t addr) {
    uint16_t v = 0;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint32_t aspf_mem_rd_u32(uint64_t addr) {
    uint32_t v = 0;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint64_t aspf_mem_rd_u64(uint64_t addr) {
    uint64_t v = 0;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

float aspf_mem_rd_f32(uint64_t addr) {
    float v = 0.0f;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

double aspf_mem_rd_f64(uint64_t addr) {
    double v = 0.0;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

void aspf_mem_wr_u8(uint64_t addr, uint8_t v) {
    memcpy((void *)(uintptr_t)addr, &v, sizeof(v));
}

void aspf_mem_wr_u16(uint64_t addr, uint16_t v) {
    memcpy((void *)(uintptr_t)addr, &v, sizeof(v));
}

void aspf_mem_wr_u32(uint64_t addr, uint32_t v) {
    memcpy((void *)(uintptr_t)addr, &v, sizeof(v));
}

void aspf_mem_wr_u64(uint64_t addr, uint64_t v) {
    memcpy((void *)(uintptr_t)addr, &v, sizeof(v));
}

void aspf_mem_wr_f32(uint64_t addr, float v) {
    memcpy((void *)(uintptr_t)addr, &v, sizeof(v));
}

void aspf_mem_wr_f64(uint64_t addr, double v) {
    memcpy((void *)(uintptr_t)addr, &v, sizeof(v));
}

void aspf_mem_rd_u128(uint64_t addr, uint64_t *out_lo, uint64_t *out_hi) {
    uint64_t lo = 0;
    uint64_t hi = 0;
    memcpy(&lo, (const void *)(uintptr_t)addr, sizeof(lo));
    memcpy(&hi, (const void *)(uintptr_t)(addr + sizeof(lo)), sizeof(hi));
    if (out_lo != NULL) {
        *out_lo = lo;
    }
    if (out_hi != NULL) {
        *out_hi = hi;
    }
}

void aspf_mem_wr_u128(uint64_t addr, uint64_t lo, uint64_t hi) {
    memcpy((void *)(uintptr_t)addr, &lo, sizeof(lo));
    memcpy((void *)(uintptr_t)(addr + sizeof(lo)), &hi, sizeof(hi));
}

void aspf_mem_copy(uint64_t dst, uint64_t src, uint64_t len) {
    if (len == 0 || dst == src) {
        return;
    }
    memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)len);
}

void aspf_mem_move(uint64_t dst, uint64_t src, uint64_t len) {
    if (len == 0 || dst == src) {
        return;
    }
    memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)len);
}

void aspf_mem_zero(uint64_t dst, uint64_t len) {
    if (len == 0) {
        return;
    }
    memset((void *)(uintptr_t)dst, 0, (size_t)len);
}

void aspf_mem_fill(uint64_t dst, uint8_t byte, uint64_t len) {
    if (len == 0) {
        return;
    }
    memset((void *)(uintptr_t)dst, (int)byte, (size_t)len);
}

int32_t aspf_mem_cmp(uint64_t a, uint64_t b, uint64_t len) {
    if (len == 0 || a == b) {
        return 0;
    }
    int r = memcmp((const void *)(uintptr_t)a, (const void *)(uintptr_t)b, (size_t)len);
    return (r < 0) ? -1 : ((r > 0) ? 1 : 0);
}

void aspf_mem_read_into(uint64_t src_addr, uint8_t *dst, uint64_t len) {
    if (len == 0 || dst == NULL) {
        return;
    }
    memmove(dst, (const void *)(uintptr_t)src_addr, (size_t)len);
}

void aspf_mem_write_from(uint64_t dst_addr, const uint8_t *src, uint64_t len) {
    if (len == 0 || src == NULL) {
        return;
    }
    memmove((void *)(uintptr_t)dst_addr, src, (size_t)len);
}

uint64_t aspf_mem_slice_ptr(const uint8_t *src) {
    return (uint64_t)(uintptr_t)src;
}

uint64_t aspf_mem_slice_ptr_u64(const uint64_t *src) {
    return (uint64_t)(uintptr_t)src;
}

void aspf_mem_write_stderr(const uint8_t *src, uint64_t len) {
    if (len == 0 || src == NULL) {
        return;
    }
    (void)fwrite(src, 1, (size_t)len, stderr);
    (void)fflush(stderr);
}

int32_t aspf_mem_last_errno(void) {
    return (int32_t)errno;
}

uint64_t aspf_mem_random_u64(void) {
    uint64_t v = 0;
#if defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || \
    defined(__NetBSD__) || defined(__DragonFly__)
    arc4random_buf(&v, sizeof(v));
    return v;
#else
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd >= 0) {
        size_t got = 0;
        uint8_t *dst = (uint8_t *)&v;
        while (got < sizeof(v)) {
            ssize_t n = read(fd, dst + got, sizeof(v) - got);
            if (n > 0) {
                got += (size_t)n;
            } else if (n < 0 && errno == EINTR) {
                continue;
            } else {
                break;
            }
        }
        (void)close(fd);
        if (got == sizeof(v)) {
            return v;
        }
    }
    abort();
#endif
}

// ---------------------------------------------------------------------------
// 2. Atomics (aligned C11/CASPAL + striped spinlock fallback for misaligned)
// ---------------------------------------------------------------------------
static void aspf_cpu_yield(void) {
#if defined(__aarch64__) || defined(__arm__)
    __asm__ volatile("yield" ::: "memory");
#elif defined(__x86_64__) || defined(__i386__)
    __asm__ volatile("pause" ::: "memory");
#else
    (void)sched_yield();
#endif
}

#define ASPF_STRIPE_COUNT 64u
#if defined(__APPLE__) && defined(__aarch64__)
#define ASPF_STRIPE_ALIGN 128
#else
#define ASPF_STRIPE_ALIGN 64
#endif

struct aspf_atomic_stripe {
    _Alignas(ASPF_STRIPE_ALIGN) _Atomic uint32_t lock;
};

struct aspf_held_stripes {
    uint32_t count;
    uint32_t indices[2];
    struct aspf_atomic_stripe *table;
};

static struct aspf_atomic_stripe g_atomic_stripes[ASPF_STRIPE_COUNT];
static _Atomic(struct aspf_atomic_stripe *) g_atomic_stripes_ptr = NULL;
static _Thread_local struct aspf_held_stripes g_held_stripes;

static inline struct aspf_atomic_stripe *aspf_active_atomic_stripes(void) {
    struct aspf_atomic_stripe *p =
        atomic_load_explicit(&g_atomic_stripes_ptr, memory_order_acquire);
    return (p != NULL) ? p : g_atomic_stripes;
}

uint64_t aspf_mem_atomic_stripes_ptr(void) {
    return (uint64_t)(uintptr_t)aspf_active_atomic_stripes();
}

void aspf_mem_set_atomic_stripes_ptr(uint64_t ptr) {
    if (ptr == 0u) {
        atomic_store_explicit(&g_atomic_stripes_ptr, g_atomic_stripes, memory_order_release);
        return;
    }
    if ((ptr & (uint64_t)(ASPF_STRIPE_ALIGN - 1u)) != 0u) {
        return;
    }
    atomic_store_explicit(
        &g_atomic_stripes_ptr,
        (struct aspf_atomic_stripe *)(uintptr_t)ptr,
        memory_order_release
    );
}

static inline void aspf_stripe_lock_one(
    struct aspf_atomic_stripe *table,
    uint32_t idx,
    uint32_t slot
) {
    uint32_t spins = 0u;
    for (;;) {
        uint32_t expected = 0u;
        if (atomic_compare_exchange_weak_explicit(
                &table[idx].lock, &expected, 1u,
                memory_order_acquire, memory_order_relaxed)) {
            break;
        }
        while (atomic_load_explicit(&table[idx].lock, memory_order_relaxed) != 0u) {
            if (spins < 64u) {
                aspf_cpu_yield();
                spins++;
            } else {
                (void)sched_yield();
            }
        }
    }
    if (slot == 0u) {
        g_held_stripes.table = table;
    }
    g_held_stripes.indices[slot] = idx;
    atomic_signal_fence(memory_order_release);
    g_held_stripes.count = slot + 1u;
    atomic_signal_fence(memory_order_seq_cst);
}

static inline void aspf_stripes_lock(uint64_t addr, size_t size, uint32_t *out_s0, uint32_t *out_s1) {
    struct aspf_atomic_stripe *table = aspf_active_atomic_stripes();
    uint32_t s0 = (uint32_t)((addr >> 6u) & (ASPF_STRIPE_COUNT - 1u));
    uint32_t s1 = (uint32_t)(((addr + (uint64_t)(size - 1u)) >> 6u) & (ASPF_STRIPE_COUNT - 1u));
    if (s0 > s1) {
        uint32_t tmp = s0;
        s0 = s1;
        s1 = tmp;
    }
    aspf_stripe_lock_one(table, s0, 0u);
    if (s1 != s0) {
        aspf_stripe_lock_one(table, s1, 1u);
    }
    *out_s0 = s0;
    *out_s1 = s1;
}

static inline void aspf_stripes_unlock(uint32_t s0, uint32_t s1) {
    struct aspf_atomic_stripe *table = g_held_stripes.table;
    if (table == NULL) {
        table = g_atomic_stripes;
    }
    atomic_signal_fence(memory_order_seq_cst);
    if (s1 != s0) {
        g_held_stripes.count = 1u;
        atomic_signal_fence(memory_order_release);
        atomic_store_explicit(&table[s1].lock, 0u, memory_order_release);
    }
    g_held_stripes.count = 0u;
    g_held_stripes.table = NULL;
    atomic_signal_fence(memory_order_release);
    atomic_store_explicit(&table[s0].lock, 0u, memory_order_release);
}

void aspf_mem_release_held_atomic_stripes(void) {
    uint32_t n = g_held_stripes.count;
    atomic_signal_fence(memory_order_acquire);
    if (__builtin_expect(n == 0u, 1)) {
        return;
    }
    struct aspf_atomic_stripe *table = g_held_stripes.table;
    if (table == NULL) {
        table = g_atomic_stripes;
    }
    if (n > 2u) {
        n = 2u;
    }
    while (n > 0u) {
        n--;
        uint32_t idx = g_held_stripes.indices[n] & (ASPF_STRIPE_COUNT - 1u);
        g_held_stripes.count = n;
        atomic_signal_fence(memory_order_release);
        atomic_store_explicit(&table[idx].lock, 0u, memory_order_release);
    }
    g_held_stripes.table = NULL;
}

// ---------------------------------------------------------------------------
// 2b. Process-global 4 KiB subpage flag and concurrency primitives
// ---------------------------------------------------------------------------
#define ASPF_HPAGE_MASK (~(uint64_t)0x3FFFull)
#define ASPF_HPAGE_SHIFT 14u
#define ASPF_RECENT_HPAGE_SLOTS 16u
#define ASPF_HPAGE_LOCK_SLOTS 64u

static _Atomic uint32_t g_subpage_flag = 0u;
static _Atomic uint64_t g_recent_prot_hpages[ASPF_RECENT_HPAGE_SLOTS];
static _Atomic uint64_t g_frozen_atomic_hpages[2];
static _Atomic uint64_t g_recent_frozen_hpages[ASPF_RECENT_HPAGE_SLOTS];
static _Atomic uint64_t g_atomic_freeze_epoch = 0u;

#define ASPF_MUTEX_INIT_1  PTHREAD_MUTEX_INITIALIZER
#define ASPF_MUTEX_INIT_4  ASPF_MUTEX_INIT_1, ASPF_MUTEX_INIT_1, ASPF_MUTEX_INIT_1, ASPF_MUTEX_INIT_1
#define ASPF_MUTEX_INIT_16 ASPF_MUTEX_INIT_4, ASPF_MUTEX_INIT_4, ASPF_MUTEX_INIT_4, ASPF_MUTEX_INIT_4
#define ASPF_MUTEX_INIT_64 ASPF_MUTEX_INIT_16, ASPF_MUTEX_INIT_16, ASPF_MUTEX_INIT_16, ASPF_MUTEX_INIT_16
static pthread_mutex_t g_hpage_locks[ASPF_HPAGE_LOCK_SLOTS] = { ASPF_MUTEX_INIT_64 };
#undef ASPF_MUTEX_INIT_64
#undef ASPF_MUTEX_INIT_16
#undef ASPF_MUTEX_INIT_4
#undef ASPF_MUTEX_INIT_1

static pthread_rwlock_t g_subpage_atomic_lock = PTHREAD_RWLOCK_INITIALIZER;

void aspf_mem_set_subpage_flag(uint32_t val) {
    atomic_store_explicit(&g_subpage_flag, (val != 0u) ? 1u : 0u, memory_order_release);
}

uint32_t aspf_mem_has_subpage_flag(void) {
    return atomic_load_explicit(&g_subpage_flag, memory_order_acquire);
}

uint64_t aspf_mem_subpage_flag_ptr(void) {
    return (uint64_t)(uintptr_t)&g_subpage_flag;
}

void aspf_mem_note_hpage_prot_change(uint64_t hp) {
    uint64_t aligned = hp & ASPF_HPAGE_MASK;
    if (aligned == 0u) {
        return;
    }
    uint32_t slot = (uint32_t)((aligned >> ASPF_HPAGE_SHIFT) & (ASPF_RECENT_HPAGE_SLOTS - 1u));
    atomic_store_explicit(&g_recent_prot_hpages[slot], aligned, memory_order_release);
}

uint32_t aspf_mem_was_hpage_recently_protected(uint64_t hp) {
    uint64_t aligned = hp & ASPF_HPAGE_MASK;
    if (aligned == 0u) {
        return 0u;
    }
    uint32_t slot = (uint32_t)((aligned >> ASPF_HPAGE_SHIFT) & (ASPF_RECENT_HPAGE_SLOTS - 1u));
    return (atomic_load_explicit(&g_recent_prot_hpages[slot], memory_order_acquire) == aligned) ? 1u : 0u;
}

void aspf_mem_hpage_lock(uint64_t hp) {
    uint32_t slot = (uint32_t)(((hp & ASPF_HPAGE_MASK) >> ASPF_HPAGE_SHIFT) & (ASPF_HPAGE_LOCK_SLOTS - 1u));
    (void)pthread_mutex_lock(&g_hpage_locks[slot]);
}

void aspf_mem_hpage_unlock(uint64_t hp) {
    uint32_t slot = (uint32_t)(((hp & ASPF_HPAGE_MASK) >> ASPF_HPAGE_SHIFT) & (ASPF_HPAGE_LOCK_SLOTS - 1u));
    (void)pthread_mutex_unlock(&g_hpage_locks[slot]);
}

void aspf_mem_subpage_atomic_rdlock(void) {
    (void)pthread_rwlock_rdlock(&g_subpage_atomic_lock);
}

void aspf_mem_subpage_atomic_wrlock(void) {
    (void)pthread_rwlock_wrlock(&g_subpage_atomic_lock);
}

void aspf_mem_subpage_atomic_unlock(void) {
    (void)pthread_rwlock_unlock(&g_subpage_atomic_lock);
}

void aspf_mem_note_frozen_atomic_hpage(uint64_t hp) {
    uint64_t aligned = hp & ASPF_HPAGE_MASK;
    if (aligned == 0u) {
        return;
    }
    uint32_t slot = (uint32_t)((aligned >> ASPF_HPAGE_SHIFT) & (ASPF_RECENT_HPAGE_SLOTS - 1u));
    atomic_store_explicit(&g_recent_frozen_hpages[slot], aligned, memory_order_release);
}

uint32_t aspf_mem_was_hpage_recently_frozen(uint64_t hp) {
    uint64_t aligned = hp & ASPF_HPAGE_MASK;
    if (aligned == 0u) {
        return 0u;
    }
    uint32_t slot = (uint32_t)((aligned >> ASPF_HPAGE_SHIFT) & (ASPF_RECENT_HPAGE_SLOTS - 1u));
    return (atomic_load_explicit(&g_recent_frozen_hpages[slot], memory_order_acquire) == aligned) ? 1u : 0u;
}

void aspf_mem_set_frozen_atomic_hpages(uint64_t hp0, uint64_t hp1) {
    uint64_t a0 = hp0 & ASPF_HPAGE_MASK;
    uint64_t a1 = hp1 & ASPF_HPAGE_MASK;
    atomic_store_explicit(&g_frozen_atomic_hpages[0], a0, memory_order_release);
    atomic_store_explicit(&g_frozen_atomic_hpages[1], a1, memory_order_release);
    if (a0 != 0u) {
        aspf_mem_note_frozen_atomic_hpage(a0);
    }
    if (a1 != 0u) {
        aspf_mem_note_frozen_atomic_hpage(a1);
    }
}

uint64_t aspf_mem_get_frozen_atomic_hpage(uint32_t slot) {
    if (slot >= 2u) {
        return 0u;
    }
    return atomic_load_explicit(&g_frozen_atomic_hpages[slot], memory_order_acquire);
}

uint32_t aspf_mem_is_hpage_frozen_atomic(uint64_t hp) {
    uint64_t aligned = hp & ASPF_HPAGE_MASK;
    if (aligned == 0u) {
        return 0u;
    }
    if (atomic_load_explicit(&g_frozen_atomic_hpages[0], memory_order_acquire) == aligned) {
        return 1u;
    }
    if (atomic_load_explicit(&g_frozen_atomic_hpages[1], memory_order_acquire) == aligned) {
        return 1u;
    }
    return 0u;
}

uint64_t aspf_mem_atomic_freeze_epoch(void) {
    return atomic_load_explicit(&g_atomic_freeze_epoch, memory_order_acquire);
}

uint64_t aspf_mem_bump_atomic_freeze_epoch(void) {
    return atomic_fetch_add_explicit(&g_atomic_freeze_epoch, 1u, memory_order_acq_rel) + 1u;
}

static inline memory_order aspf_rmw_order(uint32_t order) {
    switch (order) {
        case ASPF_ORD_RELAXED: return memory_order_relaxed;
        case ASPF_ORD_ACQUIRE: return memory_order_acquire;
        case ASPF_ORD_RELEASE: return memory_order_release;
        case ASPF_ORD_ACQ_REL: return memory_order_acq_rel;
        default:               return memory_order_seq_cst;
    }
}

static inline memory_order aspf_load_order(uint32_t order) {
    switch (order) {
        case ASPF_ORD_RELAXED: return memory_order_relaxed;
        case ASPF_ORD_ACQUIRE: return memory_order_acquire;
        default:               return memory_order_seq_cst;
    }
}

static inline memory_order aspf_store_order(uint32_t order) {
    switch (order) {
        case ASPF_ORD_RELAXED: return memory_order_relaxed;
        case ASPF_ORD_RELEASE: return memory_order_release;
        default:               return memory_order_seq_cst;
    }
}

static inline memory_order aspf_cas_fail_order(memory_order ok_mo, uint32_t fail_ord) {
    memory_order f = memory_order_seq_cst;
    switch (fail_ord) {
        case ASPF_ORD_RELAXED: f = memory_order_relaxed; break;
        case ASPF_ORD_ACQUIRE: f = memory_order_acquire; break;
        case ASPF_ORD_RELEASE: f = memory_order_relaxed; break;
        case ASPF_ORD_ACQ_REL: f = memory_order_acquire; break;
        default:               f = memory_order_seq_cst; break;
    }
    if (ok_mo == memory_order_relaxed || ok_mo == memory_order_release) {
        return memory_order_relaxed;
    }
    if ((ok_mo == memory_order_acquire || ok_mo == memory_order_acq_rel) && f == memory_order_seq_cst) {
        return memory_order_acquire;
    }
    return f;
}

static inline memory_order aspf_cas_fail_from_mo(memory_order ok_mo) {
    switch (ok_mo) {
        case memory_order_relaxed:
        case memory_order_release: return memory_order_relaxed;
        case memory_order_acquire:
        case memory_order_acq_rel: return memory_order_acquire;
        default:                   return memory_order_seq_cst;
    }
}

#define ASPF_DEFINE_ATOMIC_OPS(SUFFIX, UT, ST)                                                    \
    static inline UT aspf_apply_rmw_##SUFFIX(uint32_t op, UT old, UT v) {                         \
        switch (op) {                                                                             \
            case ASPF_RMW_XCHG: return v;                                                         \
            case ASPF_RMW_ADD:  return (UT)(old + v);                                             \
            case ASPF_RMW_SUB:  return (UT)(old - v);                                             \
            case ASPF_RMW_AND:  return (UT)(old & v);                                             \
            case ASPF_RMW_OR:   return (UT)(old | v);                                             \
            case ASPF_RMW_XOR:  return (UT)(old ^ v);                                             \
            case ASPF_RMW_UMAX: return (old < v) ? v : old;                                       \
            case ASPF_RMW_UMIN: return (v < old) ? v : old;                                       \
            case ASPF_RMW_SMAX: return ((ST)old < (ST)v) ? v : old;                               \
            case ASPF_RMW_SMIN: return ((ST)v < (ST)old) ? v : old;                               \
            default:            return old;                                                       \
        }                                                                                         \
    }                                                                                             \
                                                                                                  \
    UT aspf_mem_atomic_load_##SUFFIX(uint64_t addr, uint32_t order) {                             \
        if ((sizeof(UT) == 1u) || ((addr & (sizeof(UT) - 1u)) == 0u)) {                           \
            _Atomic UT *p = (_Atomic UT *)(uintptr_t)addr;                                        \
            return atomic_load_explicit(p, aspf_load_order(order));                               \
        }                                                                                         \
        uint32_t s0 = 0, s1 = 0;                                                                  \
        UT v = 0;                                                                                 \
        aspf_stripes_lock(addr, sizeof(UT), &s0, &s1);                                            \
        memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));                                     \
        aspf_stripes_unlock(s0, s1);                                                              \
        return v;                                                                                 \
    }                                                                                             \
                                                                                                  \
    void aspf_mem_atomic_store_##SUFFIX(uint64_t addr, UT v, uint32_t order) {                    \
        if ((sizeof(UT) == 1u) || ((addr & (sizeof(UT) - 1u)) == 0u)) {                           \
            _Atomic UT *p = (_Atomic UT *)(uintptr_t)addr;                                        \
            atomic_store_explicit(p, v, aspf_store_order(order));                                 \
            return;                                                                               \
        }                                                                                         \
        uint32_t s0 = 0, s1 = 0;                                                                  \
        aspf_stripes_lock(addr, sizeof(UT), &s0, &s1);                                            \
        memcpy((void *)(uintptr_t)addr, &v, sizeof(v));                                           \
        aspf_stripes_unlock(s0, s1);                                                              \
    }                                                                                             \
                                                                                                  \
    UT aspf_mem_atomic_rmw_##SUFFIX(uint64_t addr, uint32_t op, UT v, uint32_t order) {           \
        if ((sizeof(UT) == 1u) || ((addr & (sizeof(UT) - 1u)) == 0u)) {                           \
            _Atomic UT *p = (_Atomic UT *)(uintptr_t)addr;                                        \
            memory_order mo = aspf_rmw_order(order);                                              \
            switch (op) {                                                                         \
                case ASPF_RMW_XCHG: return atomic_exchange_explicit(p, v, mo);                    \
                case ASPF_RMW_ADD:  return atomic_fetch_add_explicit(p, v, mo);                   \
                case ASPF_RMW_SUB:  return atomic_fetch_sub_explicit(p, v, mo);                   \
                case ASPF_RMW_AND:  return atomic_fetch_and_explicit(p, v, mo);                   \
                case ASPF_RMW_OR:   return atomic_fetch_or_explicit(p, v, mo);                    \
                case ASPF_RMW_XOR:  return atomic_fetch_xor_explicit(p, v, mo);                   \
                case ASPF_RMW_UMAX:                                                               \
                case ASPF_RMW_UMIN:                                                               \
                case ASPF_RMW_SMAX:                                                               \
                case ASPF_RMW_SMIN: {                                                             \
                    memory_order fail_mo = aspf_cas_fail_from_mo(mo);                             \
                    UT old = atomic_load_explicit(p, memory_order_relaxed);                       \
                    for (;;) {                                                                    \
                        UT next = aspf_apply_rmw_##SUFFIX(op, old, v);                            \
                        if (atomic_compare_exchange_weak_explicit(p, &old, next, mo, fail_mo)) {  \
                            return old;                                                           \
                        }                                                                         \
                    }                                                                             \
                }                                                                                 \
                default:                                                                          \
                    return atomic_load_explicit(p, aspf_load_order(order));                       \
            }                                                                                     \
        }                                                                                         \
        uint32_t s0 = 0, s1 = 0;                                                                  \
        UT old = 0;                                                                               \
        aspf_stripes_lock(addr, sizeof(UT), &s0, &s1);                                            \
        memcpy(&old, (const void *)(uintptr_t)addr, sizeof(old));                                 \
        if (op <= ASPF_RMW_SMIN) {                                                                \
            UT next = aspf_apply_rmw_##SUFFIX(op, old, v);                                        \
            memcpy((void *)(uintptr_t)addr, &next, sizeof(next));                                 \
        }                                                                                         \
        aspf_stripes_unlock(s0, s1);                                                              \
        return old;                                                                               \
    }                                                                                             \
                                                                                                  \
    int32_t aspf_mem_atomic_cas_##SUFFIX(                                                         \
        uint64_t addr, UT *expected, UT desired, uint32_t ok_ord, uint32_t fail_ord               \
    ) {                                                                                           \
        if (expected == NULL) {                                                                   \
            return 0;                                                                             \
        }                                                                                         \
        if ((sizeof(UT) == 1u) || ((addr & (sizeof(UT) - 1u)) == 0u)) {                           \
            _Atomic UT *p = (_Atomic UT *)(uintptr_t)addr;                                        \
            memory_order ok_mo = aspf_rmw_order(ok_ord);                                          \
            memory_order fail_mo = aspf_cas_fail_order(ok_mo, fail_ord);                          \
            return atomic_compare_exchange_strong_explicit(p, expected, desired, ok_mo, fail_mo)  \
                ? 1 : 0;                                                                          \
        }                                                                                         \
        uint32_t s0 = 0, s1 = 0;                                                                  \
        UT cur = 0;                                                                               \
        int32_t ok = 0;                                                                           \
        aspf_stripes_lock(addr, sizeof(UT), &s0, &s1);                                            \
        memcpy(&cur, (const void *)(uintptr_t)addr, sizeof(cur));                                 \
        if (cur == *expected) {                                                                   \
            memcpy((void *)(uintptr_t)addr, &desired, sizeof(desired));                           \
            ok = 1;                                                                               \
        } else {                                                                                  \
            *expected = cur;                                                                      \
        }                                                                                         \
        aspf_stripes_unlock(s0, s1);                                                              \
        return ok;                                                                                \
    }

ASPF_DEFINE_ATOMIC_OPS(u8,  uint8_t,  int8_t)
ASPF_DEFINE_ATOMIC_OPS(u16, uint16_t, int16_t)
ASPF_DEFINE_ATOMIC_OPS(u32, uint32_t, int32_t)
ASPF_DEFINE_ATOMIC_OPS(u64, uint64_t, int64_t)

int32_t aspf_mem_try_atomic_load_u64(uint64_t addr, uint32_t order, uint64_t *out_val) {
    if (addr == 0u || out_val == NULL || addr > UINT64_MAX - 7u) {
        return -1;
    }
    memory_order mo = aspf_load_order(order);
    uint64_t v = 0u;
    if ((addr & 7u) == 0u) {
        if (mo == memory_order_seq_cst) {
            atomic_thread_fence(memory_order_seq_cst);
        }
        int32_t rc = aspf_asm_probe_ld64(addr, &v);
        if (rc != 0) {
            return -1;
        }
        if (mo == memory_order_seq_cst) {
            atomic_thread_fence(memory_order_seq_cst);
        }
        *out_val = v;
        return 0;
    }
    uint32_t s0 = 0u, s1 = 0u;
    aspf_stripes_lock(addr, sizeof(uint64_t), &s0, &s1);
    int32_t rc = aspf_asm_probe_ld64(addr, &v);
    if (g_held_stripes.count > 0u) {
        aspf_stripes_unlock(s0, s1);
    }
    if (rc != 0) {
        return -1;
    }
    if (mo == memory_order_seq_cst) {
        atomic_thread_fence(memory_order_seq_cst);
    }
    *out_val = v;
    return 0;
}

int32_t aspf_mem_atomic_cas_u128(
    uint64_t addr, uint64_t *exp_lo, uint64_t *exp_hi,
    uint64_t des_lo, uint64_t des_hi
) {
    if (exp_lo == NULL || exp_hi == NULL) {
        return 0;
    }
#if defined(__aarch64__) && defined(__APPLE__)
    if ((addr & 15u) == 0u) {
        uint64_t orig_lo = *exp_lo;
        uint64_t orig_hi = *exp_hi;
        aspf_asm_caspal128(addr, exp_lo, exp_hi, des_lo, des_hi);
        return (*exp_lo == orig_lo && *exp_hi == orig_hi) ? 1 : 0;
    }
#endif
    uint32_t s0 = 0, s1 = 0;
    uint64_t cur_lo = 0;
    uint64_t cur_hi = 0;
    int32_t ok = 0;
    aspf_stripes_lock(addr, 16u, &s0, &s1);
    memcpy(&cur_lo, (const void *)(uintptr_t)addr, sizeof(cur_lo));
    memcpy(&cur_hi, (const void *)(uintptr_t)(addr + 8u), sizeof(cur_hi));
    if (cur_lo == *exp_lo && cur_hi == *exp_hi) {
        memcpy((void *)(uintptr_t)addr, &des_lo, sizeof(des_lo));
        memcpy((void *)(uintptr_t)(addr + 8u), &des_hi, sizeof(des_hi));
        ok = 1;
    } else {
        *exp_lo = cur_lo;
        *exp_hi = cur_hi;
    }
    aspf_stripes_unlock(s0, s1);
    return ok;
}

void aspf_mem_fence(uint32_t order) {
    if (order == ASPF_ORD_RELAXED) {
        return;
    }
    atomic_thread_fence(aspf_rmw_order(order));
}

uint16_t aspf_mem_rd_acq_u16(uint64_t addr) {
    if (__builtin_expect((addr & 1u) == 0u, 1)) {
        _Atomic uint16_t *p = (_Atomic uint16_t *)(uintptr_t)addr;
        return atomic_load_explicit(p, memory_order_acquire);
    }
    return aspf_mem_atomic_load_u16(addr, ASPF_ORD_ACQUIRE);
}

uint32_t aspf_mem_rd_acq_u32(uint64_t addr) {
    if (__builtin_expect((addr & 3u) == 0u, 1)) {
        _Atomic uint32_t *p = (_Atomic uint32_t *)(uintptr_t)addr;
        return atomic_load_explicit(p, memory_order_acquire);
    }
    return aspf_mem_atomic_load_u32(addr, ASPF_ORD_ACQUIRE);
}

uint64_t aspf_mem_rd_acq_u64(uint64_t addr) {
    if (__builtin_expect((addr & 7u) == 0u, 1)) {
        _Atomic uint64_t *p = (_Atomic uint64_t *)(uintptr_t)addr;
        return atomic_load_explicit(p, memory_order_acquire);
    }
    return aspf_mem_atomic_load_u64(addr, ASPF_ORD_ACQUIRE);
}

void aspf_mem_wr_rel_u16(uint64_t addr, uint16_t v) {
    if (__builtin_expect((addr & 1u) == 0u, 1)) {
        _Atomic uint16_t *p = (_Atomic uint16_t *)(uintptr_t)addr;
        atomic_store_explicit(p, v, memory_order_release);
        return;
    }
    aspf_mem_atomic_store_u16(addr, v, ASPF_ORD_RELEASE);
}

void aspf_mem_wr_rel_u32(uint64_t addr, uint32_t v) {
    if (__builtin_expect((addr & 3u) == 0u, 1)) {
        _Atomic uint32_t *p = (_Atomic uint32_t *)(uintptr_t)addr;
        atomic_store_explicit(p, v, memory_order_release);
        return;
    }
    aspf_mem_atomic_store_u32(addr, v, ASPF_ORD_RELEASE);
}

void aspf_mem_wr_rel_u64(uint64_t addr, uint64_t v) {
    if (__builtin_expect((addr & 7u) == 0u, 1)) {
        _Atomic uint64_t *p = (_Atomic uint64_t *)(uintptr_t)addr;
        atomic_store_explicit(p, v, memory_order_release);
        return;
    }
    aspf_mem_atomic_store_u64(addr, v, ASPF_ORD_RELEASE);
}

// ---------------------------------------------------------------------------
// 3. Executable memory (MAP_JIT / W^X / icache) & VM helpers
// ---------------------------------------------------------------------------
static int aspf_prot_to_posix(uint32_t prot, int *out) {
    if ((prot & ~7u) != 0u) {
        return -EINVAL;
    }
    int p = PROT_NONE;
    if (prot & ASPF_PROT_READ)  p |= PROT_READ;
    if (prot & ASPF_PROT_WRITE) p |= PROT_WRITE;
    if (prot & ASPF_PROT_EXEC)  p |= PROT_EXEC;
    *out = p;
    return 0;
}

uint64_t aspf_jit_alloc(uint64_t len) {
    if (len == 0) {
        errno = EINVAL;
        return 0;
    }
#if defined(__APPLE__) && TARGET_OS_OSX
    void *p = mmap(
        NULL,
        (size_t)len,
        PROT_READ | PROT_WRITE | PROT_EXEC,
        MAP_PRIVATE | MAP_ANON | MAP_JIT,
        -1,
        0
    );
    if (p == MAP_FAILED) {
        return 0;
    }
    return (uint64_t)(uintptr_t)p;
#else
    errno = EPERM;
    return 0;
#endif
}

int32_t aspf_jit_free(uint64_t addr, uint64_t len) {
    if (addr == 0 || len == 0) {
        return -EINVAL;
    }
    if (munmap((void *)(uintptr_t)addr, (size_t)len) != 0) {
        return -errno;
    }
    return 0;
}

int32_t aspf_jit_probe_writable(void) {
#if defined(__APPLE__) && TARGET_OS_OSX
    uint64_t ps = aspf_mem_page_size();
    uint64_t p = aspf_jit_alloc(ps);
    if (p == 0) {
        return 0;
    }
    (void)aspf_jit_free(p, ps);
    return 1;
#else
    return 0;
#endif
}

void aspf_jit_write_protect(int32_t enable_exec) {
#if defined(__APPLE__) && TARGET_OS_OSX && defined(__aarch64__)
    pthread_jit_write_protect_np(enable_exec ? 1 : 0);
#else
    (void)enable_exec;
#endif
}

void aspf_jit_icache_invalidate(uint64_t addr, uint64_t len) {
    if (addr == 0 || len == 0) {
        return;
    }
#if defined(__APPLE__)
    sys_icache_invalidate((void *)(uintptr_t)addr, (size_t)len);
#else
    char *start = (char *)(uintptr_t)addr;
    __builtin___clear_cache(start, start + (size_t)len);
#endif
}

// ---------------------------------------------------------------------------
// 3b. Lock-free MAP_JIT LSE2 self-patching region registry
// ---------------------------------------------------------------------------
static _Atomic uint64_t g_lse2_traps = 0u;
static _Atomic uint64_t g_lse2_patched = 0u;

#if defined(__APPLE__) && TARGET_OS_OSX && defined(__aarch64__)
typedef struct {
    // 3-state seqlock (mod 4): 0 = FREE (reusable), 1 = WRITING, 2 = LIVE,
    // 3 = UNREGISTERING (draining `active_patchers` and clearing fields).
    _Alignas(64) _Atomic uint64_t seq;
    _Atomic uint64_t code_lo;
    _Atomic uint64_t code_hi;
    _Atomic uint64_t slab_cur;
    _Atomic uint64_t slab_end;
    _Atomic uint32_t active_patchers;
} AspfLse2Region;

static AspfLse2Region g_lse2_regions[ASPF_LSE2_MAX_REGIONS];
static _Atomic uint32_t g_lse2_region_n = 0u;

static inline uint64_t aspf_lse2_gen_from_seq(uint64_t s_live) {
    return ((s_live >> 2u) + 1ull) & 0x0000FFFFFFFFFFFFull;
}

static inline int aspf_lse2_b_reach(uint64_t site, uint64_t target, int64_t *out_diff) {
    if ((site & 3u) != 0u || (target & 3u) != 0u) {
        return 0;
    }
    int64_t diff = 0;
    if (target >= site) {
        uint64_t d = target - site;
        if (d >= (128ull << 20u)) {
            return 0;
        }
        diff = (int64_t)d;
    } else {
        uint64_t d = site - target;
        if (d > (128ull << 20u)) {
            return 0;
        }
        diff = -(int64_t)d;
    }
    if (out_diff != NULL) {
        *out_diff = diff;
    }
    return 1;
}

// Async-signal-safe, lock-free self-patching of a faulting
// LDAPR/LDAPUR/STLR/STLUR inside a registered writable MAP_JIT region to a
// 16-byte exact-TSO island (`ldur; dmb ishld; b pc+4` or
// `dmb ishst; stur; b pc+4`). Caller passes 48-bit clean, 4-byte-aligned `pc`.
static int aspf_lse2_try_patch(uint64_t pc, uint32_t insn) {
    uint32_t size = (insn >> 30u) & 3u;
    if (size == 0u) {
        return 0;
    }
    uint32_t rn = (insn >> 5u) & 31u;
    uint32_t rt = insn & 31u;
    int is_load = 0;
    uint32_t plain_word = 0u;
    if ((insn & 0x3FFFFC00u) == 0x38BFC000u) {
        // ldapr -> ldur rt, [rn, #0]
        is_load = 1;
        plain_word = 0x38400000u | (size << 30u) | (rn << 5u) | rt;
    } else if ((insn & 0x3FE00C00u) == 0x19400000u) {
        // ldapur -> ldur rt, [rn, #imm9]
        uint32_t imm9 = (insn >> 12u) & 0x1FFu;
        is_load = 1;
        plain_word = 0x38400000u | (size << 30u) | (imm9 << 12u) | (rn << 5u) | rt;
    } else if ((insn & 0x3FFFFC00u) == 0x089FFC00u) {
        // stlr -> stur rt, [rn, #0]
        is_load = 0;
        plain_word = 0x38000000u | (size << 30u) | (rn << 5u) | rt;
    } else if ((insn & 0x3FE00C00u) == 0x19000000u) {
        // stlur -> stur rt, [rn, #imm9]
        uint32_t imm9 = (insn >> 12u) & 0x1FFu;
        is_load = 0;
        plain_word = 0x38000000u | (size << 30u) | (imm9 << 12u) | (rn << 5u) | rt;
    } else {
        return 0;
    }

    uint32_t n = atomic_load_explicit(&g_lse2_region_n, memory_order_acquire);
    if (n > (uint32_t)ASPF_LSE2_MAX_REGIONS) {
        n = (uint32_t)ASPF_LSE2_MAX_REGIONS;
    }
    AspfLse2Region *found = NULL;
    uint64_t seq_live = 0u;
    uint64_t slab_end = 0u;
    for (uint32_t i = 0u; i < n; ++i) {
        AspfLse2Region *r = &g_lse2_regions[i];
        uint64_t s1 = atomic_load_explicit(&r->seq, memory_order_acquire);
        if ((s1 & 3u) != 2u) {
            continue;
        }
        uint64_t lo = atomic_load_explicit(&r->code_lo, memory_order_relaxed);
        uint64_t hi = atomic_load_explicit(&r->code_hi, memory_order_relaxed);
        if (hi == 0u || pc < lo || pc >= hi) {
            continue;
        }
        uint64_t send = atomic_load_explicit(&r->slab_end, memory_order_relaxed);
        atomic_thread_fence(memory_order_seq_cst);
        uint64_t s2 = atomic_load_explicit(&r->seq, memory_order_relaxed);
        if (s1 != s2) {
            continue;
        }
        // Pin slot against concurrent unregister/munmap (Dekker seq_cst pair
        // with `aspf_mem_lse2_unregister_region`).
        (void)atomic_fetch_add_explicit(&r->active_patchers, 1u, memory_order_seq_cst);
        if (atomic_load_explicit(&r->seq, memory_order_seq_cst) != s1) {
            (void)atomic_fetch_sub_explicit(&r->active_patchers, 1u, memory_order_release);
            continue;
        }
        found = r;
        seq_live = s1;
        slab_end = send;
        break;
    }
    if (found == NULL) {
        return 0;
    }

    int patched = 0;
    _Atomic uint32_t *pc_atom = (_Atomic uint32_t *)(uintptr_t)pc;
    if (atomic_load_explicit(pc_atom, memory_order_acquire) != insn) {
        patched = 1;
        goto out_unpin;
    }

    // Reserve a 16-byte island without wrapping `slab_cur` past `slab_end`.
    uint64_t isl = atomic_load_explicit(&found->slab_cur, memory_order_acquire);
    for (;;) {
        if (atomic_load_explicit(&found->seq, memory_order_acquire) != seq_live) {
            goto out_unpin;
        }
        if (isl > UINT64_MAX - 16ull || isl + 16ull > slab_end) {
            goto out_unpin;
        }
        if (atomic_compare_exchange_weak_explicit(
                &found->slab_cur, &isl, isl + 16ull,
                memory_order_acq_rel, memory_order_acquire)) {
            break;
        }
    }
    if (atomic_load_explicit(&found->seq, memory_order_acquire) != seq_live) {
        goto out_unpin;
    }
    int64_t diff_to = 0;
    int64_t diff_back = 0;
    if (!aspf_lse2_b_reach(pc, isl, &diff_to) ||
        !aspf_lse2_b_reach(isl + 8ull, pc + 4ull, &diff_back)) {
        goto out_unpin;
    }

    uint32_t b_to_isl = 0x14000000u | ((uint32_t)(diff_to / 4) & 0x03FFFFFFu);
    uint32_t b_back = 0x14000000u | ((uint32_t)(diff_back / 4) & 0x03FFFFFFu);

    // `pc` was executing inside a registered MAP_JIT mapping so APRR is RX (1).
    pthread_jit_write_protect_np(0);
    uint32_t *p = (uint32_t *)(uintptr_t)isl;
    if (is_load) {
        p[0] = plain_word;
        p[1] = 0xD50339BFu; // dmb ishld
    } else {
        p[0] = 0xD5033ABFu; // dmb ishst
        p[1] = plain_word;
    }
    p[2] = b_back;
    p[3] = 0xD503201Fu; // nop
    sys_icache_invalidate((void *)(uintptr_t)isl, 16u);
    uint32_t expected = insn;
    if (atomic_compare_exchange_strong_explicit(
            pc_atom, &expected, b_to_isl,
            memory_order_release, memory_order_relaxed)) {
        sys_icache_invalidate((void *)(uintptr_t)pc, 4u);
        (void)atomic_fetch_add_explicit(&g_lse2_patched, 1ull, memory_order_relaxed);
    }
    pthread_jit_write_protect_np(1);
    patched = 1;

out_unpin:
    (void)atomic_fetch_sub_explicit(&found->active_patchers, 1u, memory_order_release);
    return patched;
}
#endif

uint64_t aspf_mem_lse2_register_region(
    uint64_t code_lo, uint64_t code_hi, uint64_t slab_lo, uint64_t slab_hi
) {
#if defined(__APPLE__) && TARGET_OS_OSX && defined(__aarch64__)
    if (code_lo == 0u || slab_lo == 0u) {
        return 0u;
    }
    if (((code_lo | code_hi | slab_lo | slab_hi) & 3u) != 0u) {
        return 0u;
    }
    if (code_lo >= code_hi) {
        return 0u;
    }
    if (slab_lo > UINT64_MAX - 16ull || slab_lo + 16ull > slab_hi) {
        return 0u;
    }
    if (!(code_hi <= slab_lo || slab_hi <= code_lo)) {
        return 0u;
    }
    for (uint32_t slot = 0u; slot < (uint32_t)ASPF_LSE2_MAX_REGIONS; ++slot) {
        AspfLse2Region *r = &g_lse2_regions[slot];
        uint64_t s = atomic_load_explicit(&r->seq, memory_order_acquire);
        if ((s & 3u) != 0u) {
            continue;
        }
        if (!atomic_compare_exchange_strong_explicit(
                &r->seq, &s, s + 1ull,
                memory_order_acq_rel, memory_order_relaxed)) {
            continue;
        }
        atomic_store_explicit(&r->code_lo, code_lo, memory_order_relaxed);
        atomic_store_explicit(&r->code_hi, code_hi, memory_order_relaxed);
        atomic_store_explicit(&r->slab_cur, slab_lo, memory_order_relaxed);
        atomic_store_explicit(&r->slab_end, slab_hi, memory_order_relaxed);
        uint32_t want_n = slot + 1u;
        uint32_t cur_n = atomic_load_explicit(&g_lse2_region_n, memory_order_relaxed);
        while (cur_n < want_n) {
            if (atomic_compare_exchange_weak_explicit(
                    &g_lse2_region_n, &cur_n, want_n,
                    memory_order_release, memory_order_relaxed)) {
                break;
            }
        }
        uint64_t s_live = s + 2ull;
        atomic_store_explicit(&r->seq, s_live, memory_order_release);
        uint64_t gen = aspf_lse2_gen_from_seq(s_live);
        return (gen << 16u) | (uint64_t)(slot + 1u);
    }
    return 0u;
#else
    (void)code_lo;
    (void)code_hi;
    (void)slab_lo;
    (void)slab_hi;
    return 0u;
#endif
}

void aspf_mem_lse2_unregister_region(uint64_t handle) {
#if defined(__APPLE__) && TARGET_OS_OSX && defined(__aarch64__)
    uint64_t slot1 = handle & 0xFFFFull;
    if (slot1 == 0u || slot1 > (uint64_t)ASPF_LSE2_MAX_REGIONS) {
        return;
    }
    uint64_t want_gen = handle >> 16u;
    AspfLse2Region *r = &g_lse2_regions[(uint32_t)(slot1 - 1u)];
    uint64_t s = atomic_load_explicit(&r->seq, memory_order_acquire);
    if ((s & 3u) != 2u || aspf_lse2_gen_from_seq(s) != want_gen) {
        return;
    }
    // Transition LIVE (2) -> UNREGISTERING (3); seq_cst pairs with the reader's
    // `active_patchers` fetch_add + `seq` load so no reader starts patching
    // once we observe `active_patchers == 0`.
    if (!atomic_compare_exchange_strong_explicit(
            &r->seq, &s, s + 1ull,
            memory_order_seq_cst, memory_order_relaxed)) {
        return;
    }
    atomic_thread_fence(memory_order_seq_cst);
    uint32_t spins = 0u;
    while (atomic_load_explicit(&r->active_patchers, memory_order_seq_cst) != 0u) {
        if (spins < 64u) {
            aspf_cpu_yield();
            spins++;
        } else {
            (void)sched_yield();
        }
    }
    atomic_store_explicit(&r->code_lo, 0u, memory_order_relaxed);
    atomic_store_explicit(&r->code_hi, 0u, memory_order_relaxed);
    atomic_store_explicit(&r->slab_cur, 0u, memory_order_relaxed);
    atomic_store_explicit(&r->slab_end, 0u, memory_order_relaxed);
    // Transition UNREGISTERING (3) -> FREE (0) so a new registration may reclaim it.
    atomic_store_explicit(&r->seq, s + 2ull, memory_order_release);
#else
    (void)handle;
#endif
}

uint64_t aspf_mem_lse2_trap_count(void) {
    return atomic_load_explicit(&g_lse2_traps, memory_order_relaxed);
}

uint64_t aspf_mem_lse2_patch_count(void) {
    return atomic_load_explicit(&g_lse2_patched, memory_order_relaxed);
}

uint64_t aspf_mem_vm_alloc(uint64_t hint, uint64_t len, uint32_t prot, int32_t fixed) {
    if (len == 0) {
        errno = EINVAL;
        return 0;
    }
    int mprot = PROT_NONE;
    if (aspf_prot_to_posix(prot, &mprot) != 0) {
        errno = EINVAL;
        return 0;
    }
    int flags = MAP_PRIVATE | MAP_ANON;
    if (fixed != 0) {
        if (hint == 0) {
            errno = EINVAL;
            return 0;
        }
        flags |= MAP_FIXED;
    }
    void *p = mmap((void *)(uintptr_t)hint, (size_t)len, mprot, flags, -1, 0);
    if (p == MAP_FAILED) {
        return 0;
    }
    return (uint64_t)(uintptr_t)p;
}

int32_t aspf_mem_vm_protect(uint64_t addr, uint64_t len, uint32_t prot) {
    if (addr == 0 || len == 0) {
        return -EINVAL;
    }
    int mprot = PROT_NONE;
    if (aspf_prot_to_posix(prot, &mprot) != 0) {
        return -EINVAL;
    }
    if (mprotect((void *)(uintptr_t)addr, (size_t)len, mprot) != 0) {
        return -errno;
    }
    return 0;
}

#if defined(__APPLE__)
static int aspf_prot_to_vm_prot(uint32_t prot, vm_prot_t *out) {
    if ((prot & ~7u) != 0u) {
        return -EINVAL;
    }
    vm_prot_t p = VM_PROT_NONE;
    if (prot & ASPF_PROT_READ)  p |= VM_PROT_READ;
    if (prot & ASPF_PROT_WRITE) p |= VM_PROT_WRITE;
    if (prot & ASPF_PROT_EXEC)  p |= VM_PROT_EXECUTE;
    *out = p;
    return 0;
}

static int32_t aspf_kr_to_errno(kern_return_t kr) {
    switch (kr) {
        case KERN_SUCCESS:            return 0;
        case KERN_INVALID_ADDRESS:    return EFAULT;
        case KERN_PROTECTION_FAILURE: return EACCES;
        case KERN_NO_SPACE:           return ENOMEM;
        case KERN_RESOURCE_SHORTAGE:  return ENOMEM;
        case KERN_INVALID_ARGUMENT:   return EINVAL;
        case KERN_MEMORY_FAILURE:     return EFAULT;
        case KERN_MEMORY_ERROR:       return EIO;
        default:                      return EINVAL;
    }
}

static int aspf_align_up_u64(uint64_t v, uint64_t align, uint64_t *out) {
    uint64_t mask = align - 1u;
    if (v > UINT64_MAX - mask) {
        return 0;
    }
    *out = (v + mask) & ~mask;
    return 1;
}
#endif

int32_t aspf_mem_vm_protect_max(uint64_t addr, uint64_t len, uint32_t cur_prot, uint32_t max_prot) {
    if (addr == 0 || len == 0 || len > UINT64_MAX - addr) {
        return -EINVAL;
    }
    if ((cur_prot & ~7u) != 0u || (max_prot & ~7u) != 0u || (cur_prot & ~max_prot) != 0u) {
        return -EINVAL;
    }
#if defined(__APPLE__)
    vm_prot_t vcur = VM_PROT_NONE;
    vm_prot_t vmax = VM_PROT_NONE;
    (void)aspf_prot_to_vm_prot(cur_prot, &vcur);
    (void)aspf_prot_to_vm_prot(max_prot, &vmax);
    vm_map_t task = mach_task_self();
#if TARGET_OS_OSX
    kern_return_t kr = mach_vm_protect(task, (mach_vm_address_t)addr, (mach_vm_size_t)len, TRUE, vmax);
    if (kr != KERN_SUCCESS) {
        return -aspf_kr_to_errno(kr);
    }
    kr = mach_vm_protect(task, (mach_vm_address_t)addr, (mach_vm_size_t)len, FALSE, vcur);
    if (kr != KERN_SUCCESS) {
        return -aspf_kr_to_errno(kr);
    }
#else
    kern_return_t kr = vm_protect(task, (vm_address_t)addr, (vm_size_t)len, TRUE, vmax);
    if (kr != KERN_SUCCESS) {
        return -aspf_kr_to_errno(kr);
    }
    kr = vm_protect(task, (vm_address_t)addr, (vm_size_t)len, FALSE, vcur);
    if (kr != KERN_SUCCESS) {
        return -aspf_kr_to_errno(kr);
    }
#endif
    return 0;
#else
    int mcur = PROT_NONE;
    (void)aspf_prot_to_posix(cur_prot, &mcur);
    if (mprotect((void *)(uintptr_t)addr, (size_t)len, mcur) != 0) {
        return -errno;
    }
    return 0;
#endif
}

uint64_t aspf_mem_vm_find_gap(uint64_t min_addr, uint64_t max_addr, uint64_t len, uint64_t align) {
    if (len == 0) {
        errno = EINVAL;
        return 0;
    }
    uint64_t ps = aspf_mem_page_size();
    uint64_t eff_align = (align == 0) ? ps : align;
    if ((eff_align & (eff_align - 1u)) != 0u) {
        errno = EINVAL;
        return 0;
    }
    if (min_addr >= max_addr) {
        errno = ENOMEM;
        return 0;
    }
#if defined(__APPLE__)
    vm_map_t task = mach_task_self();
    uint64_t map_min = (eff_align >= ps) ? eff_align : ps;
#ifdef MACH_VM_MAX_ADDRESS
    uint64_t map_max = (uint64_t)MACH_VM_MAX_ADDRESS;
#else
    uint64_t map_max = UINT64_MAX;
#endif
#ifdef TASK_VM_INFO_REV2_COUNT
    task_vm_info_data_t vm_info;
    memset(&vm_info, 0, sizeof(vm_info));
    mach_msg_type_number_t vm_cnt = TASK_VM_INFO_COUNT;
    if (task_info(task, TASK_VM_INFO, (task_info_t)&vm_info, &vm_cnt) == KERN_SUCCESS &&
        vm_cnt >= TASK_VM_INFO_REV2_COUNT) {
        if ((uint64_t)vm_info.min_address > map_min) {
            map_min = (uint64_t)vm_info.min_address;
        }
        if (vm_info.max_address != 0 && (uint64_t)vm_info.max_address < map_max) {
            map_max = (uint64_t)vm_info.max_address;
        }
    }
#endif
    if (max_addr > map_max) {
        max_addr = map_max;
    }
    uint64_t cursor = (min_addr < map_min) ? map_min : min_addr;
    if (!aspf_align_up_u64(cursor, eff_align, &cursor)) {
        errno = ENOMEM;
        return 0;
    }
    while (cursor < max_addr && len <= max_addr - cursor) {
        struct vm_region_basic_info_64 info;
        memset(&info, 0, sizeof(info));
        mach_msg_type_number_t count = VM_REGION_BASIC_INFO_COUNT_64;
        mach_port_t obj = MACH_PORT_NULL;
        uint64_t reg_addr_u64 = 0;
        uint64_t reg_size_u64 = 0;
#if TARGET_OS_OSX
        mach_vm_address_t reg_addr = (mach_vm_address_t)cursor;
        mach_vm_size_t reg_size = 0;
        kern_return_t kr = mach_vm_region(
            task, &reg_addr, &reg_size, VM_REGION_BASIC_INFO_64,
            (vm_region_info_t)&info, &count, &obj
        );
        reg_addr_u64 = (uint64_t)reg_addr;
        reg_size_u64 = (uint64_t)reg_size;
#else
        vm_address_t reg_addr = (vm_address_t)cursor;
        vm_size_t reg_size = 0;
        kern_return_t kr = vm_region_64(
            task, &reg_addr, &reg_size, VM_REGION_BASIC_INFO_64,
            (vm_region_info_t)&info, &count, &obj
        );
        reg_addr_u64 = (uint64_t)reg_addr;
        reg_size_u64 = (uint64_t)reg_size;
#endif
        if (obj != MACH_PORT_NULL) {
            (void)mach_port_deallocate(task, obj);
        }
        if (kr == KERN_INVALID_ADDRESS) {
            return cursor;
        }
        if (kr != KERN_SUCCESS) {
            errno = aspf_kr_to_errno(kr);
            return 0;
        }
        if (reg_addr_u64 >= cursor && reg_addr_u64 - cursor >= len) {
            return cursor;
        }
        if (reg_size_u64 == 0 || reg_addr_u64 > UINT64_MAX - reg_size_u64) {
            errno = ENOMEM;
            return 0;
        }
        uint64_t reg_end = reg_addr_u64 + reg_size_u64;
        if (reg_end <= cursor) {
            errno = ENOMEM;
            return 0;
        }
        if (!aspf_align_up_u64(reg_end, eff_align, &cursor)) {
            errno = ENOMEM;
            return 0;
        }
    }
    errno = ENOMEM;
    return 0;
#else
    (void)min_addr;
    (void)max_addr;
    (void)len;
    (void)eff_align;
    errno = ENOSYS;
    return 0;
#endif
}

uint64_t aspf_mem_vm_remap_alias(uint64_t src_addr, uint64_t len, uint64_t dst_hint, uint32_t prot) {
    if (src_addr == 0 || len == 0 || len > UINT64_MAX - src_addr) {
        errno = EINVAL;
        return 0;
    }
    uint64_t ps = aspf_mem_page_size();
    uint64_t pmask = ps - 1u;
    if ((src_addr & pmask) != 0u || (len & pmask) != 0u || (dst_hint & pmask) != 0u) {
        errno = EINVAL;
        return 0;
    }
#if defined(__APPLE__)
    vm_prot_t want_prot = VM_PROT_NONE;
    if (aspf_prot_to_vm_prot(prot, &want_prot) != 0) {
        errno = EINVAL;
        return 0;
    }
    vm_map_t task = mach_task_self();
    vm_prot_t cur_prot = VM_PROT_NONE;
    vm_prot_t max_prot = VM_PROT_NONE;
    kern_return_t kr;
#if TARGET_OS_OSX
    mach_vm_address_t target = 0;
    if (dst_hint != 0u) {
        target = (mach_vm_address_t)dst_hint;
        kr = mach_vm_remap(
            task, &target, (mach_vm_size_t)len, 0,
            VM_FLAGS_FIXED,
            task, (mach_vm_address_t)src_addr,
            FALSE,
            &cur_prot, &max_prot,
            VM_INHERIT_NONE
        );
        if (kr == KERN_NO_SPACE || kr == KERN_INVALID_ADDRESS) {
            target = 0;
            kr = mach_vm_remap(
                task, &target, (mach_vm_size_t)len, 0,
                VM_FLAGS_ANYWHERE,
                task, (mach_vm_address_t)src_addr,
                FALSE,
                &cur_prot, &max_prot,
                VM_INHERIT_NONE
            );
        }
    } else {
        kr = mach_vm_remap(
            task, &target, (mach_vm_size_t)len, 0,
            VM_FLAGS_ANYWHERE,
            task, (mach_vm_address_t)src_addr,
            FALSE,
            &cur_prot, &max_prot,
            VM_INHERIT_NONE
        );
    }
    if (kr != KERN_SUCCESS) {
        errno = aspf_kr_to_errno(kr);
        return 0;
    }
    if (target == 0) {
        (void)mach_vm_deallocate(task, target, (mach_vm_size_t)len);
        errno = ENOMEM;
        return 0;
    }
    if (cur_prot != want_prot) {
        kr = mach_vm_protect(task, target, (mach_vm_size_t)len, FALSE, want_prot);
        if (kr != KERN_SUCCESS) {
            (void)mach_vm_deallocate(task, target, (mach_vm_size_t)len);
            errno = aspf_kr_to_errno(kr);
            return 0;
        }
    }
    return (uint64_t)target;
#else
    vm_address_t target = 0;
    if (dst_hint != 0u) {
        target = (vm_address_t)dst_hint;
        kr = vm_remap(
            task, &target, (vm_size_t)len, 0,
            VM_FLAGS_FIXED,
            task, (vm_address_t)src_addr,
            FALSE,
            &cur_prot, &max_prot,
            VM_INHERIT_NONE
        );
        if (kr == KERN_NO_SPACE || kr == KERN_INVALID_ADDRESS) {
            target = 0;
            kr = vm_remap(
                task, &target, (vm_size_t)len, 0,
                VM_FLAGS_ANYWHERE,
                task, (vm_address_t)src_addr,
                FALSE,
                &cur_prot, &max_prot,
                VM_INHERIT_NONE
            );
        }
    } else {
        kr = vm_remap(
            task, &target, (vm_size_t)len, 0,
            VM_FLAGS_ANYWHERE,
            task, (vm_address_t)src_addr,
            FALSE,
            &cur_prot, &max_prot,
            VM_INHERIT_NONE
        );
    }
    if (kr != KERN_SUCCESS) {
        errno = aspf_kr_to_errno(kr);
        return 0;
    }
    if (target == 0) {
        (void)vm_deallocate(task, target, (vm_size_t)len);
        errno = ENOMEM;
        return 0;
    }
    if (cur_prot != want_prot) {
        kr = vm_protect(task, target, (vm_size_t)len, FALSE, want_prot);
        if (kr != KERN_SUCCESS) {
            (void)vm_deallocate(task, target, (vm_size_t)len);
            errno = aspf_kr_to_errno(kr);
            return 0;
        }
    }
    return (uint64_t)target;
#endif
#else
    (void)prot;
    errno = ENOSYS;
    return 0;
#endif
}

int32_t aspf_mem_vm_free(uint64_t addr, uint64_t len) {
    if (addr == 0 || len == 0) {
        return -EINVAL;
    }
    if (munmap((void *)(uintptr_t)addr, (size_t)len) != 0) {
        return -errno;
    }
    return 0;
}

int32_t aspf_mem_can_reserve_exact(uint64_t addr, uint64_t len) {
    if (addr == 0 || len == 0 || len > UINT64_MAX - addr) {
        errno = EINVAL;
        return 0;
    }
    uint64_t got = aspf_mem_vm_alloc(addr, len, ASPF_PROT_NONE, 0);
    if (got == 0u) {
        return 0;
    }
    int saved_errno = errno;
    (void)munmap((void *)(uintptr_t)got, (size_t)len);
    errno = saved_errno;
    return (got == addr) ? 1 : 0;
}

int32_t aspf_mem_reexec_self(uint32_t next_attempt) {
    if (next_attempt > 16u) {
        errno = EINVAL;
        return -1;
    }
#if defined(__APPLE__) && TARGET_OS_OSX
    uint8_t exe_buf[4096];
    uint64_t n = aspf_static_aot_exe_path(exe_buf, sizeof(exe_buf));
    if (n == 0u || n >= sizeof(exe_buf)) {
        errno = ENAMETOOLONG;
        return -1;
    }
    char ***argvp = _NSGetArgv();
    if (argvp == NULL || *argvp == NULL || (*argvp)[0] == NULL) {
        errno = EINVAL;
        return -1;
    }
    char num_buf[16];
    int nn = snprintf(num_buf, sizeof(num_buf), "%u", (unsigned)next_attempt);
    if (nn <= 0 || (size_t)nn >= sizeof(num_buf)) {
        errno = EINVAL;
        return -1;
    }
    if (setenv("PORT_BASE_RETRY_ATTEMPT", num_buf, 1) != 0) {
        return -1;
    }
    (void)execv((const char *)exe_buf, *argvp);
    return -1;
#else
    errno = ENOSYS;
    return -1;
#endif
}

uint64_t aspf_mem_page_size(void) {
    long ps = sysconf(_SC_PAGESIZE);
    return (ps > 0) ? (uint64_t)ps : 4096u;
}

uint32_t aspf_mem_perf_core_count(void) {
#if defined(__APPLE__)
    int32_t val = 0;
    size_t len = sizeof(val);
    if (sysctlbyname("hw.perflevel0.logicalcpu", &val, &len, NULL, 0) == 0
        && len == sizeof(val)
        && val > 0) {
        return (uint32_t)val;
    }
#endif
    return 0u;
}

int32_t aspf_mem_shm_create(uint64_t size) {
    if (size == 0 || size > (uint64_t)INT64_MAX) {
        return -EINVAL;
    }
    const char *dir = getenv("TMPDIR");
    if (dir == NULL || dir[0] == '\0') {
        dir = "/tmp";
    }
    char tmpl[512];
    size_t dlen = strlen(dir);
    while (dlen > 1 && dir[dlen - 1] == '/') {
        dlen--;
    }
    int n = snprintf(tmpl, sizeof(tmpl), "%.*s/aspf-shm-XXXXXX", (int)dlen, dir);
    if (n <= 0 || (size_t)n >= sizeof(tmpl)) {
        n = snprintf(tmpl, sizeof(tmpl), "/tmp/aspf-shm-XXXXXX");
        if (n <= 0 || (size_t)n >= sizeof(tmpl)) {
            return -ENAMETOOLONG;
        }
    }
    int fd = mkstemp(tmpl);
    if (fd < 0) {
        return -errno;
    }
    (void)unlink(tmpl);
    (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
    if (ftruncate(fd, (off_t)size) != 0) {
        int err = errno;
        (void)close(fd);
        return -err;
    }
    return (int32_t)fd;
}

int32_t aspf_mem_fd_dup(int32_t fd) {
    if (fd < 0) {
        return -EBADF;
    }
    int dupfd = fcntl((int)fd, F_DUPFD_CLOEXEC, 0);
    if (dupfd < 0) {
        return -errno;
    }
    return (int32_t)dupfd;
}

int32_t aspf_mem_fd_close(int32_t fd) {
    if (fd < 0) {
        return -EBADF;
    }
    if (close((int)fd) != 0) {
        return -errno;
    }
    return 0;
}

int64_t aspf_mem_fd_size(int32_t fd) {
    if (fd < 0) {
        return -EBADF;
    }
    struct stat st;
    if (fstat((int)fd, &st) != 0) {
        return -errno;
    }
    if (st.st_size < 0) {
        return 0;
    }
    return (int64_t)st.st_size;
}

int32_t aspf_mem_fd_truncate(int32_t fd, uint64_t size) {
    if (fd < 0) {
        return -EBADF;
    }
    if (size > (uint64_t)INT64_MAX) {
        return -EINVAL;
    }
    if (ftruncate((int)fd, (off_t)size) != 0) {
        return -errno;
    }
    return 0;
}

uint64_t aspf_mem_vm_map_fd(
    int32_t fd,
    uint64_t offset,
    uint64_t len,
    uint32_t prot,
    uint64_t hint,
    int32_t fixed,
    int32_t shared
) {
    if (fd < 0 || len == 0 || offset > (uint64_t)INT64_MAX || (prot & ASPF_PROT_EXEC) != 0) {
        errno = EINVAL;
        return 0;
    }
    int mprot = PROT_NONE;
    if (aspf_prot_to_posix(prot, &mprot) != 0) {
        errno = EINVAL;
        return 0;
    }
    int flags = (shared != 0) ? MAP_SHARED : MAP_PRIVATE;
    if (fixed != 0) {
        if (hint == 0) {
            errno = EINVAL;
            return 0;
        }
        flags |= MAP_FIXED;
    }
    void *p = mmap((void *)(uintptr_t)hint, (size_t)len, mprot, flags, (int)fd, (off_t)offset);
    if (p == MAP_FAILED) {
        return 0;
    }
    return (uint64_t)(uintptr_t)p;
}

int32_t aspf_mem_vm_flush(uint64_t addr, uint64_t len) {
    if (addr == 0 || len == 0) {
        return -EINVAL;
    }
    if (msync((void *)(uintptr_t)addr, (size_t)len, MS_SYNC) != 0) {
        return -errno;
    }
    return 0;
}

int32_t aspf_mem_map_file_ro_nofollow(
    const uint8_t *path, uint64_t path_len, uint64_t max_bytes,
    uint64_t *out_addr, uint64_t *out_len
) {
    if (out_addr == NULL || out_len == NULL) {
        return -EINVAL;
    }
    *out_addr = 0;
    *out_len = 0;
    if (path == NULL || path_len == 0) {
        return -EINVAL;
    }
    char buf[4096];
    if (path_len >= sizeof(buf)) {
        return -ENAMETOOLONG;
    }
    if (memchr(path, '\0', (size_t)path_len) != NULL) {
        return -EINVAL;
    }
    memcpy(buf, path, (size_t)path_len);
    buf[path_len] = '\0';

    int fd = open(buf, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) {
        return -errno;
    }
    struct stat st;
    if (fstat(fd, &st) != 0) {
        int err = errno;
        (void)close(fd);
        return -err;
    }
    if (!S_ISREG(st.st_mode)) {
        int err = S_ISDIR(st.st_mode) ? EISDIR : EINVAL;
        (void)close(fd);
        return -err;
    }
    if (st.st_size < 0) {
        (void)close(fd);
        return -EIO;
    }
    uint64_t fsz = (uint64_t)st.st_size;
    if (fsz > max_bytes || fsz > (uint64_t)SIZE_MAX) {
        (void)close(fd);
        return -EFBIG;
    }
    if (fsz == 0u) {
        (void)close(fd);
        return 0;
    }
    void *p = mmap(NULL, (size_t)fsz, PROT_READ, MAP_PRIVATE, fd, 0);
    int map_err = errno;
    (void)close(fd);
    if (p == MAP_FAILED) {
        return -map_err;
    }
    if (fsz >= 65536u) {
#if defined(MADV_WILLNEED)
        (void)madvise(p, (size_t)fsz, MADV_WILLNEED);
#elif defined(POSIX_MADV_WILLNEED)
        (void)posix_madvise(p, (size_t)fsz, POSIX_MADV_WILLNEED);
#endif
    }
    *out_addr = (uint64_t)(uintptr_t)p;
    *out_len = fsz;
    return 0;
}

int32_t aspf_mem_unmap_file(uint64_t addr, uint64_t len) {
    if (len == 0u) {
        return (addr == 0u) ? 0 : -EINVAL;
    }
    if (addr == 0u) {
        return -EINVAL;
    }
    if (munmap((void *)(uintptr_t)addr, (size_t)len) != 0) {
        return -errno;
    }
    return 0;
}

int32_t aspf_file_flock(int32_t fd, int32_t op) {
    if (fd < 0) {
        return -EBADF;
    }
    int fl_op = 0;
    switch (op) {
        case ASPF_FLOCK_UN:    fl_op = LOCK_UN; break;
        case ASPF_FLOCK_EX:    fl_op = LOCK_EX; break;
        case ASPF_FLOCK_EX_NB: fl_op = LOCK_EX | LOCK_NB; break;
        case ASPF_FLOCK_SH:    fl_op = LOCK_SH; break;
        default:               return -EINVAL;
    }
    int rc;
    do {
        rc = flock((int)fd, fl_op);
    } while (rc != 0 && errno == EINTR);
    return (rc == 0) ? 0 : -errno;
}

int32_t aspf_file_statvfs(
    const uint8_t *path, uint64_t path_len,
    uint64_t *out_bsize, uint64_t *out_frsize,
    uint64_t *out_blocks, uint64_t *out_bfree, uint64_t *out_bavail
) {
    if (out_bsize == NULL || out_frsize == NULL
        || out_blocks == NULL || out_bfree == NULL || out_bavail == NULL) {
        return -EINVAL;
    }
    *out_bsize = 0;
    *out_frsize = 0;
    *out_blocks = 0;
    *out_bfree = 0;
    *out_bavail = 0;
    if (path == NULL || path_len == 0) {
        return -EINVAL;
    }
    char buf[4096];
    if (path_len >= sizeof(buf)) {
        return -ENAMETOOLONG;
    }
    if (memchr(path, '\0', (size_t)path_len) != NULL) {
        return -EINVAL;
    }
    memcpy(buf, path, (size_t)path_len);
    buf[path_len] = '\0';

    struct statvfs sv;
    int rc;
    do {
        rc = statvfs(buf, &sv);
    } while (rc != 0 && errno == EINTR);
    if (rc != 0) {
        return -errno;
    }
    *out_bsize = (uint64_t)sv.f_bsize;
    *out_frsize = (uint64_t)sv.f_frsize;
    *out_blocks = (uint64_t)sv.f_blocks;
    *out_bfree = (uint64_t)sv.f_bfree;
    *out_bavail = (uint64_t)sv.f_bavail;
    return 0;
}

int32_t aspf_file_kqueue_create(void) {
#if defined(__APPLE__)
    int kq = kqueue();
    if (kq < 0) {
        return -errno;
    }
    int flags = fcntl(kq, F_GETFD, 0);
    if (flags >= 0) {
        (void)fcntl(kq, F_SETFD, flags | FD_CLOEXEC);
    }
    return (int32_t)kq;
#else
    return -ENOSYS;
#endif
}

int32_t aspf_file_kqueue_watch_vnode(int32_t kq, const uint8_t *path, uint64_t path_len) {
#if defined(__APPLE__)
    if (kq < 0 || path == NULL || path_len == 0) {
        return -EINVAL;
    }
    char buf[4096];
    if (path_len >= sizeof(buf)) {
        return -ENAMETOOLONG;
    }
    if (memchr(path, '\0', (size_t)path_len) != NULL) {
        return -EINVAL;
    }
    memcpy(buf, path, (size_t)path_len);
    buf[path_len] = '\0';
    int oflags = O_RDONLY | O_CLOEXEC;
#ifdef O_EVTONLY
    oflags = O_EVTONLY | O_CLOEXEC;
#endif
    int fd;
    do {
        fd = open(buf, oflags);
    } while (fd < 0 && errno == EINTR);
    if (fd < 0) {
        return -errno;
    }
    struct kevent ev;
    uint32_t fflags = NOTE_WRITE | NOTE_DELETE | NOTE_EXTEND | NOTE_ATTRIB | NOTE_LINK | NOTE_RENAME | NOTE_REVOKE;
    EV_SET(&ev, (uintptr_t)fd, EVFILT_VNODE, EV_ADD | EV_CLEAR, fflags, 0, NULL);
    int rc;
    do {
        rc = kevent((int)kq, &ev, 1, NULL, 0, NULL);
    } while (rc < 0 && errno == EINTR);
    if (rc < 0) {
        int err = errno;
        close(fd);
        return -err;
    }
    return (int32_t)fd;
#else
    (void)kq;
    (void)path;
    (void)path_len;
    return -ENOSYS;
#endif
}

int32_t aspf_file_kqueue_poll(int32_t kq, uint32_t timeout_ms) {
#if defined(__APPLE__)
    if (kq < 0) {
        return -EBADF;
    }
    struct timespec ts;
    ts.tv_sec = (time_t)(timeout_ms / 1000u);
    ts.tv_nsec = (long)((timeout_ms % 1000u) * 1000000u);
    struct kevent out;
    int rc;
    do {
        rc = kevent((int)kq, NULL, 0, &out, 1, &ts);
    } while (rc < 0 && errno == EINTR);
    if (rc < 0) {
        return -errno;
    }
    return rc > 0 ? 1 : 0;
#else
    (void)kq;
    (void)timeout_ms;
    return -ENOSYS;
#endif
}

int32_t aspf_file_kqueue_close(int32_t fd) {
    if (fd < 0) {
        return 0;
    }
    if (close((int)fd) != 0) {
        return -errno;
    }
    return 0;
}

// ---------------------------------------------------------------------------
// 4. Thread-local storage & atomic global slots
// ---------------------------------------------------------------------------
static _Thread_local uint64_t g_tls_fast[ASPF_TLS_FAST_SLOTS];
static _Atomic uint64_t g_global_slots[ASPF_GLOBAL_SLOTS];

uint64_t aspf_tls_get(uint32_t slot) {
    if (slot >= ASPF_TLS_FAST_SLOTS) {
        return 0;
    }
    return g_tls_fast[slot];
}

void aspf_tls_set(uint32_t slot, uint64_t val) {
    if (slot >= ASPF_TLS_FAST_SLOTS) {
        return;
    }
    g_tls_fast[slot] = val;
}

int32_t aspf_tls_key_create(uint32_t *out_key, void (*dtor)(uint64_t)) {
    if (out_key == NULL) {
        return -EINVAL;
    }
    pthread_key_t key = 0;
    void (*raw_dtor)(void *) = NULL;
    if (dtor != NULL) {
        uintptr_t fn_addr = (uintptr_t)dtor;
        memcpy(&raw_dtor, &fn_addr, sizeof(raw_dtor));
    }
    int rc = pthread_key_create(&key, raw_dtor);
    if (rc != 0) {
        return -rc;
    }
    if ((uint64_t)key > UINT32_MAX) {
        (void)pthread_key_delete(key);
        return -ERANGE;
    }
    *out_key = (uint32_t)key;
    return 0;
}

int32_t aspf_tls_key_delete(uint32_t key) {
    int rc = pthread_key_delete((pthread_key_t)key);
    return (rc == 0) ? 0 : -rc;
}

uint64_t aspf_tls_key_get(uint32_t key) {
    return (uint64_t)(uintptr_t)pthread_getspecific((pthread_key_t)key);
}

int32_t aspf_tls_key_set(uint32_t key, uint64_t val) {
    int rc = pthread_setspecific((pthread_key_t)key, (const void *)(uintptr_t)val);
    return (rc == 0) ? 0 : -rc;
}

uint64_t aspf_mem_global_load(uint32_t slot) {
    if (slot >= ASPF_GLOBAL_SLOTS) {
        return 0;
    }
    return atomic_load_explicit(&g_global_slots[slot], memory_order_seq_cst);
}

void aspf_mem_global_store(uint32_t slot, uint64_t val) {
    if (slot >= ASPF_GLOBAL_SLOTS) {
        return;
    }
    atomic_store_explicit(&g_global_slots[slot], val, memory_order_seq_cst);
}

int32_t aspf_mem_global_cas(uint32_t slot, uint64_t *expected, uint64_t desired) {
    if (slot >= ASPF_GLOBAL_SLOTS || expected == NULL) {
        return 0;
    }
    return atomic_compare_exchange_strong_explicit(
        &g_global_slots[slot], expected, desired, memory_order_seq_cst, memory_order_seq_cst
    ) ? 1 : 0;
}

// ---------------------------------------------------------------------------
// 5. Detached / joinable OS threads
// ---------------------------------------------------------------------------
struct aspf_thr_start {
    aspf_thr_entry_fn entry;
    uint64_t arg;
};

static void *aspf_thr_trampoline(void *raw) {
    struct aspf_thr_start st;
    memcpy(&st, raw, sizeof(st));
    free(raw);
    st.entry(st.arg);
    return NULL;
}

int32_t aspf_thr_spawn(
    uint64_t *out_handle,
    uint64_t stack_size,
    int32_t detached,
    aspf_thr_entry_fn entry,
    uint64_t arg
) {
    if (entry == NULL) {
        return -EINVAL;
    }
    if (detached == 0 && out_handle == NULL) {
        return -EINVAL;
    }
    struct aspf_thr_start *st = (struct aspf_thr_start *)malloc(sizeof(*st));
    if (st == NULL) {
        return -ENOMEM;
    }
    st->entry = entry;
    st->arg = arg;

    pthread_attr_t attr;
    int rc = pthread_attr_init(&attr);
    if (rc != 0) {
        free(st);
        return -rc;
    }
    if (stack_size != 0) {
        rc = pthread_attr_setstacksize(&attr, (size_t)stack_size);
        if (rc != 0) {
            (void)pthread_attr_destroy(&attr);
            free(st);
            return -rc;
        }
    }
    if (detached != 0) {
        rc = pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        if (rc != 0) {
            (void)pthread_attr_destroy(&attr);
            free(st);
            return -rc;
        }
    }

    pthread_t tid;
    rc = pthread_create(&tid, &attr, aspf_thr_trampoline, st);
    (void)pthread_attr_destroy(&attr);
    if (rc != 0) {
        free(st);
        return -rc;
    }
    if (out_handle != NULL) {
        *out_handle = (detached != 0) ? 0u : (uint64_t)(uintptr_t)tid;
    }
    return 0;
}

int32_t aspf_thr_join(uint64_t handle) {
    if (handle == 0) {
        return -EINVAL;
    }
    int rc = pthread_join((pthread_t)(uintptr_t)handle, NULL);
    return (rc == 0) ? 0 : -rc;
}

int32_t aspf_thr_detach(uint64_t handle) {
    if (handle == 0) {
        return -EINVAL;
    }
    int rc = pthread_detach((pthread_t)(uintptr_t)handle);
    return (rc == 0) ? 0 : -rc;
}

uint64_t aspf_thr_self_id(void) {
#if defined(__APPLE__)
    uint64_t tid = 0;
    (void)pthread_threadid_np(NULL, &tid);
    return tid;
#else
    return (uint64_t)(uintptr_t)pthread_self();
#endif
}

void aspf_thr_yield(void) {
    (void)sched_yield();
}

// ---------------------------------------------------------------------------
// 6. Bridge trampoline dispatch slot (loaded by arm64_trampoline.S)
// ---------------------------------------------------------------------------
__attribute__((visibility("hidden"))) _Atomic uintptr_t aspf_bridge_dispatch_ptr = 0;

void aspf_asm_set_bridge_dispatch(aspf_bridge_dispatch_fn fn) {
    atomic_store_explicit(&aspf_bridge_dispatch_ptr, (uintptr_t)fn, memory_order_release);
}

#if defined(__aarch64__) && defined(__APPLE__)
// Resolved once on first anchor_enter so anchor_jump remains async-signal-safe
// and links cleanly without AddressSanitizer (Mach-O ld64 rejects unresolved
// .weak_reference symbols without -undefined dynamic_lookup).
__attribute__((visibility("hidden"))) _Atomic uintptr_t aspf_asm_asan_no_return_ptr = 0;
__attribute__((visibility("hidden"))) _Atomic uintptr_t aspf_asm_asan_unpoison_ptr = 0;
__attribute__((visibility("hidden"))) _Atomic uint32_t  aspf_asm_asan_inited = 0;
static pthread_once_t g_aspf_asan_once = PTHREAD_ONCE_INIT;

static void aspf_asm_asan_resolve_once(void) {
    void *sym = dlsym(RTLD_DEFAULT, "__asan_handle_no_return");
    void *unp = dlsym(RTLD_DEFAULT, "__asan_unpoison_stack_memory");
    atomic_store_explicit(&aspf_asm_asan_unpoison_ptr, (uintptr_t)unp, memory_order_release);
    atomic_store_explicit(&aspf_asm_asan_no_return_ptr, (uintptr_t)sym, memory_order_release);
    atomic_store_explicit(&aspf_asm_asan_inited, 1u, memory_order_release);
}

__attribute__((visibility("hidden"))) void aspf_asm_asan_init(void);
__attribute__((visibility("hidden"))) void aspf_asm_asan_init(void) {
    (void)pthread_once(&g_aspf_asan_once, aspf_asm_asan_resolve_once);
}

#if defined(__has_attribute)
#if __has_attribute(no_sanitize)
__attribute__((no_sanitize("address")))
#endif
#endif
void aspf_asm_asan_unpoison_stack_at(uint64_t base, uint64_t low_off, uint64_t high_off) {
    uintptr_t fn_raw = atomic_load_explicit(&aspf_asm_asan_unpoison_ptr, memory_order_acquire);
    if (fn_raw == 0u || base == 0u || (base & 7u) != 0u || (low_off & 7u) != 0u || (high_off & 7u) != 0u) {
        return;
    }
    if (low_off > UINT64_MAX - base || high_off > UINT64_MAX - base) {
        return;
    }
    // Read directly under `no_sanitize("address")` so no ASan-intercepted memcpy
    // touches the still-poisoned stack slot while `sp == anchor.sp`.
    uint64_t raw_lo_u64 = *(const volatile uint64_t *)(uintptr_t)(base + low_off);
    uint64_t raw_hi_u64 = *(const volatile uint64_t *)(uintptr_t)(base + high_off);
    pthread_t self = pthread_self();
    uintptr_t top = (uintptr_t)pthread_get_stackaddr_np(self);
    size_t size = pthread_get_stacksize_np(self);
    if (top == 0u || size == 0u || size > top) {
        return;
    }
    uintptr_t bottom = top - (uintptr_t)size;
    uintptr_t hi = (uintptr_t)raw_hi_u64;
    uintptr_t raw_lo = (uintptr_t)raw_lo_u64;
    if (hi < bottom || hi > top || raw_lo == 0u || raw_lo >= hi) {
        return;
    }
    const uintptr_t red_zone = 128u;
    const uintptr_t overflow_slop = 1024u * 1024u;
    uintptr_t lo;
    if (raw_lo >= bottom) {
        lo = (raw_lo - bottom > red_zone) ? (raw_lo - red_zone) : bottom;
    } else if (bottom - raw_lo <= overflow_slop) {
        lo = bottom;
    } else {
        // Ignore unrelated stacks (e.g. a translated guest SP).
        return;
    }
    lo &= ~(uintptr_t)7u;
    hi = (hi + 7u) & ~(uintptr_t)7u;
    if (hi > top) {
        hi = top;
    }
    if (lo < hi) {
        void (*unpoison_fn)(uintptr_t, uintptr_t) = (void (*)(uintptr_t, uintptr_t))fn_raw;
        unpoison_fn(lo, hi - lo);
    }
}
#endif

#if !(defined(__aarch64__) && defined(__APPLE__))
uint64_t aspf_asm_cntvct(void) { return 0; }
uint64_t aspf_asm_cntvct_ordered(void) { return 0; }
uint64_t aspf_asm_cntvctss(void) { return 0; }
uint64_t aspf_asm_cntfrq(void) { return 0; }
uint64_t aspf_asm_read_fpcr(void) { return 0; }
void     aspf_asm_write_fpcr(uint64_t v) { (void)v; }
double   aspf_asm_frinti_f64(double x) { return x; }
void     aspf_asm_dsb_isb(void) {}
uint64_t aspf_asm_anchor_enter(aspf_anchor_t *a, void (*f)(uint64_t), uint64_t arg) {
    (void)a;
    f(arg);
    return 0;
}
_Noreturn void aspf_asm_anchor_jump(const aspf_anchor_t *a, uint64_t val) {
    (void)a;
    (void)val;
    abort();
}
void aspf_asm_asan_unpoison_stack_at(uint64_t base, uint64_t low_off, uint64_t high_off) {
    (void)base;
    (void)low_off;
    (void)high_off;
}
void     aspf_asm_call_fenced(uint64_t host_fn, aspf_call_frame_t *frame) { (void)host_fn; (void)frame; abort(); }
void     aspf_asm_call_plain(uint64_t host_fn, aspf_call_frame_t *frame, int32_t with_stack) {
    (void)host_fn; (void)frame; (void)with_stack; abort();
}
uint64_t aspf_asm_call_jit(uint64_t code_addr, uint64_t cpu_addr) {
    if (code_addr == 0u) {
        abort();
    }
    uint64_t (*fn)(uint64_t) = NULL;
    uintptr_t raw = (uintptr_t)code_addr;
    memcpy(&fn, &raw, sizeof(fn));
    return fn(cpu_addr);
}
uint64_t aspf_asm_bridge_trampoline_addr(void) { return 0; }
void     aspf_asm_capture_nv(uint64_t out_nv[10], uint64_t out_fls[3]) {
    if (out_nv != NULL) memset(out_nv, 0, 10u * sizeof(uint64_t));
    if (out_fls != NULL) memset(out_fls, 0, 3u * sizeof(uint64_t));
}
void    aspf_asm_probe_bounds(uint64_t *out_begin, uint64_t *out_end) {
    if (out_begin != NULL) *out_begin = 0;
    if (out_end != NULL) *out_end = 0;
}
int32_t aspf_asm_probe_ld8 (uint64_t addr, uint64_t *out_val) { uint64_t v = aspf_mem_rd_u8(addr);  if (out_val != NULL) *out_val = v; return 0; }
int32_t aspf_asm_probe_ld16(uint64_t addr, uint64_t *out_val) { uint64_t v = aspf_mem_rd_u16(addr); if (out_val != NULL) *out_val = v; return 0; }
int32_t aspf_asm_probe_ld32(uint64_t addr, uint64_t *out_val) { uint64_t v = aspf_mem_rd_u32(addr); if (out_val != NULL) *out_val = v; return 0; }
int32_t aspf_asm_probe_ld64(uint64_t addr, uint64_t *out_val) { uint64_t v = aspf_mem_rd_u64(addr); if (out_val != NULL) *out_val = v; return 0; }
int32_t aspf_asm_probe_st8 (uint64_t addr, uint8_t val) { aspf_mem_wr_u8(addr, val); return 0; }
void    aspf_asm_caspal128(uint64_t addr, uint64_t *lo, uint64_t *hi, uint64_t rep_lo, uint64_t rep_hi) {
    (void)aspf_mem_atomic_cas_u128(addr, lo, hi, rep_lo, rep_hi);
}
#endif

void aspf_asm_call_plain_out2(
    uint64_t host_fn, aspf_call_frame_t *frame, uint32_t out_gpr, uint64_t *out0, uint64_t *out1
) {
    if (frame == NULL) {
        return;
    }
    uint64_t buf[2] = {0, 0};
    if (out_gpr < 8u) {
        frame->gpr[out_gpr] = (uint64_t)(uintptr_t)&buf[0];
    }
    aspf_asm_call_plain(host_fn, frame, 0);
    if (out0 != NULL) {
        *out0 = buf[0];
    }
    if (out1 != NULL) {
        *out1 = buf[1];
    }
}

static _Atomic uint32_t g_cpu_features = 0;
static _Atomic uint32_t g_cpu_features_inited = 0;
// Read by arm64_trampoline.S: 0 = unprobed, 1 = FEAT_ECV absent, 2 = FEAT_ECV present.
__attribute__((visibility("hidden"))) _Atomic uint32_t aspf_cpu_ecv_state = 0;
static pthread_once_t   g_cpu_features_once = PTHREAD_ONCE_INIT;

#if defined(__APPLE__) && defined(__aarch64__)
static int aspf_sysctl_flag(const char *name) {
    uint32_t val = 0;
    size_t sz = sizeof(val);
    return (sysctlbyname(name, &val, &sz, NULL, 0) == 0 && sz == sizeof(val) && val != 0u) ? 1 : 0;
}
#endif

static void aspf_cpu_features_probe_once(void) {
    uint32_t bits = 0u;
#if defined(__APPLE__) && defined(__aarch64__)
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_AFP"))    bits |= ASPF_CPU_FEAT_AFP;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_ECV"))    bits |= ASPF_CPU_FEAT_ECV;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_LSE2"))   bits |= ASPF_CPU_FEAT_LSE2;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_LRCPC2")) bits |= ASPF_CPU_FEAT_LRCPC2;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_SHA256")) bits |= ASPF_CPU_FEAT_SHA256;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_AES"))    bits |= ASPF_CPU_FEAT_AES;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_CRC32"))  bits |= ASPF_CPU_FEAT_CRC32;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_PMULL"))  bits |= ASPF_CPU_FEAT_PMULL;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_SHA1"))   bits |= ASPF_CPU_FEAT_SHA1;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_FlagM"))  bits |= ASPF_CPU_FEAT_FLAGM;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_FlagM2")) bits |= ASPF_CPU_FEAT_FLAGM2;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_I8MM"))   bits |= ASPF_CPU_FEAT_I8MM;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_SHA3"))   bits |= ASPF_CPU_FEAT_SHA3;
    if (aspf_sysctl_flag("hw.optional.arm.FEAT_RPRES"))  bits |= ASPF_CPU_FEAT_RPRES;
#endif
    atomic_store_explicit(
        &aspf_cpu_ecv_state,
        ((bits & ASPF_CPU_FEAT_ECV) != 0u) ? 2u : 1u,
        memory_order_release
    );
    atomic_store_explicit(&g_cpu_features, bits, memory_order_release);
    atomic_store_explicit(&g_cpu_features_inited, 1u, memory_order_release);
}

uint32_t aspf_cpu_features(void) {
    if (__builtin_expect(atomic_load_explicit(&g_cpu_features_inited, memory_order_acquire) == 0u, 0)) {
        (void)pthread_once(&g_cpu_features_once, aspf_cpu_features_probe_once);
    }
    return atomic_load_explicit(&g_cpu_features, memory_order_relaxed);
}

uint32_t aspf_cpu_rpres_rcp_f32(uint32_t bits) {
    float x = 0.0f;
    memcpy(&x, &bits, sizeof(x));
    float r = 0.0f;
#if defined(__aarch64__)
    uint64_t saved = 0;
    __asm__ volatile("mrs %0, fpcr" : "=r"(saved));
    if (saved != 2ull) {
        __asm__ volatile("msr fpcr, %0" :: "r"(2ull));
    }
    __asm__ volatile("frecpe %s0, %s1" : "=w"(r) : "w"(x));
    if (saved != 2ull) {
        __asm__ volatile("msr fpcr, %0" :: "r"(saved));
    }
#else
    r = (float)(1.0 / (double)x);
#endif
    uint32_t out = 0;
    memcpy(&out, &r, sizeof(out));
    return out;
}

uint32_t aspf_cpu_rpres_rsqrt_f32(uint32_t bits) {
    float x = 0.0f;
    memcpy(&x, &bits, sizeof(x));
    float r = 0.0f;
#if defined(__aarch64__)
    uint64_t saved = 0;
    __asm__ volatile("mrs %0, fpcr" : "=r"(saved));
    if (saved != 2ull) {
        __asm__ volatile("msr fpcr, %0" :: "r"(2ull));
    }
    __asm__ volatile("frsqrte %s0, %s1" : "=w"(r) : "w"(x));
    if (saved != 2ull) {
        __asm__ volatile("msr fpcr, %0" :: "r"(saved));
    }
#else
    r = (float)(1.0 / __builtin_sqrt((double)x));
#endif
    uint32_t out = 0;
    memcpy(&out, &r, sizeof(out));
    return out;
}

// ---------------------------------------------------------------------------
// 7. Signal altstack & sigaction helpers
// ---------------------------------------------------------------------------
#ifdef NSIG
#define ASPF_MAX_SIG NSIG
#else
#define ASPF_MAX_SIG 64
#endif

struct aspf_altstack_rec {
    void *base;
    size_t len;
};

static pthread_once_t g_altstack_key_once = PTHREAD_ONCE_INIT;
static pthread_key_t  g_altstack_key;
static int            g_altstack_key_rc = 0;

static void aspf_altstack_dtor(void *ptr) {
    struct aspf_altstack_rec *rec = (struct aspf_altstack_rec *)ptr;
    if (rec == NULL) {
        return;
    }
    if (rec->base != NULL) {
        stack_t cur = {0};
        int cur_rc = sigaltstack(NULL, &cur);
        if (cur_rc != 0 || ((cur.ss_flags & SS_ONSTACK) != 0 && cur.ss_sp == rec->base)) {
            free(rec);
            return;
        }
        if (cur.ss_sp == rec->base && (cur.ss_flags & SS_DISABLE) == 0) {
            stack_t dis = {0};
            dis.ss_flags = SS_DISABLE;
            if (sigaltstack(&dis, NULL) != 0) {
                free(rec);
                return;
            }
        }
        (void)munmap(rec->base, rec->len);
    }
    free(rec);
}

static void aspf_altstack_key_init(void) {
    g_altstack_key_rc = pthread_key_create(&g_altstack_key, aspf_altstack_dtor);
}

enum {
    ASPF_SIG_EMPTY = 0u,
    ASPF_SIG_INSTALLED = 1u,
    ASPF_SIG_BUSY = 2u
};

static pthread_mutex_t       g_sig_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic uintptr_t     g_sig_handlers[ASPF_MAX_SIG];
static struct sigaction      g_sig_prev[ASPF_MAX_SIG];
// Per-signal async-signal-safe state:
//   0 = empty (unlocked), 1 = installed & g_sig_prev[sig] valid (unlocked),
//   2 = locked by an in-flight install/restore on this signal.
static _Atomic uint32_t      g_sig_state[ASPF_MAX_SIG];

// Block all catchable signals while holding a per-signal atomic slot lock so an
// async signal on the same thread cannot re-enter `aspf_sig_restore_async` and
// self-deadlock on its own slot. Uses only POSIX async-signal-safe routines.
static int aspf_sig_block_all(sigset_t *prev_mask) {
    sigset_t mask;
    if (sigfillset(&mask) != 0) {
        return 0;
    }
    return pthread_sigmask(SIG_BLOCK, &mask, prev_mask) == 0;
}

static void aspf_sig_unblock_restore(int masked, const sigset_t *prev_mask) {
    if (masked) {
        (void)pthread_sigmask(SIG_SETMASK, prev_mask, NULL);
    }
}

// Acquire `g_sig_state[sig]` (`ASPF_SIG_EMPTY` or `ASPF_SIG_INSTALLED` -> `ASPF_SIG_BUSY`).
// Strictly async-signal-safe: lock-free atomics and CPU yield only (no mutexes).
static uint32_t aspf_sig_slot_lock(int32_t sig) {
    uint32_t cur = atomic_load_explicit(&g_sig_state[sig], memory_order_relaxed);
    for (;;) {
        while (cur == ASPF_SIG_BUSY) {
            aspf_cpu_yield();
            cur = atomic_load_explicit(&g_sig_state[sig], memory_order_relaxed);
        }
        if (atomic_compare_exchange_weak_explicit(
                &g_sig_state[sig], &cur, ASPF_SIG_BUSY,
                memory_order_acquire, memory_order_relaxed)) {
            return cur;
        }
        aspf_cpu_yield();
    }
}

static void aspf_sig_trampoline(int sig, siginfo_t *info, void *uctx) {
    if (sig <= 0 || sig >= ASPF_MAX_SIG) {
        return;
    }
    uintptr_t raw = atomic_load_explicit(&g_sig_handlers[sig], memory_order_acquire);
    if (raw == 0) {
        return;
    }
    aspf_sig_handler_fn fn = (aspf_sig_handler_fn)raw;
    uint64_t fault_addr = 0;
    uint32_t esr = 0;
    uint64_t *ss_regs = NULL;
    uint8_t *ns_regs = NULL;

#if defined(__APPLE__) && defined(__aarch64__)
    int have_far = 0;
    if (uctx != NULL) {
        ucontext_t *uc = (ucontext_t *)uctx;
        if (uc->uc_mcontext != NULL) {
            esr = uc->uc_mcontext->__es.__esr;
            ss_regs = (uint64_t *)&uc->uc_mcontext->__ss;
            ns_regs = (uint8_t *)&uc->uc_mcontext->__ns.__v[0];
            if (sig == SIGSEGV || sig == SIGBUS) {
                fault_addr = uc->uc_mcontext->__es.__far;
                have_far = 1;
            }
        }
    }
    if (!have_far && info != NULL) {
        fault_addr = (uint64_t)(uintptr_t)info->si_addr;
    }
#else
    if (info != NULL) {
        fault_addr = (uint64_t)(uintptr_t)info->si_addr;
    }
#endif

    fn((int32_t)sig, fault_addr, esr, ss_regs, ns_regs, uctx);
}

int32_t aspf_thr_install_altstack(uint64_t bytes) {
    (void)pthread_once(&g_altstack_key_once, aspf_altstack_key_init);
    if (g_altstack_key_rc != 0) {
        return -g_altstack_key_rc;
    }
    size_t sz = (bytes == 0) ? (2u * 1024u * 1024u) : (size_t)bytes;
    stack_t cur = {0};
    if (sigaltstack(NULL, &cur) != 0) {
        return -errno;
    }
    if ((cur.ss_flags & SS_ONSTACK) != 0) {
        return -EPERM;
    }
    struct aspf_altstack_rec *rec = (struct aspf_altstack_rec *)pthread_getspecific(g_altstack_key);
    if (rec != NULL && rec->base != NULL && rec->len >= sz &&
        cur.ss_sp == rec->base && (cur.ss_flags & SS_DISABLE) == 0) {
        return 0;
    }
    void *mem = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (mem == MAP_FAILED) {
        return -errno;
    }
    int created_rec = 0;
    if (rec == NULL) {
        rec = (struct aspf_altstack_rec *)calloc(1u, sizeof(*rec));
        if (rec == NULL) {
            (void)munmap(mem, sz);
            return -ENOMEM;
        }
        int krc = pthread_setspecific(g_altstack_key, rec);
        if (krc != 0) {
            free(rec);
            (void)munmap(mem, sz);
            return -krc;
        }
        created_rec = 1;
    }
    stack_t ss = {0};
    ss.ss_sp = mem;
    ss.ss_size = sz;
    ss.ss_flags = 0;
    if (sigaltstack(&ss, NULL) != 0) {
        int err = errno;
        if (created_rec) {
            (void)pthread_setspecific(g_altstack_key, NULL);
            free(rec);
        }
        (void)munmap(mem, sz);
        return -err;
    }
    if (rec->base != NULL) {
        (void)munmap(rec->base, rec->len);
    }
    rec->base = mem;
    rec->len = sz;
    return 0;
}

static int aspf_sig_valid(int32_t sig) {
    if (sig <= 0 || sig >= ASPF_MAX_SIG) {
        return 0;
    }
    if (sig == SIGKILL || sig == SIGSTOP) {
        return 0;
    }
    return 1;
}

static int aspf_sig_is_trampoline(const struct sigaction *sa) {
    return (sa->sa_flags & SA_SIGINFO) != 0 && sa->sa_sigaction == aspf_sig_trampoline;
}

static int aspf_sig_set_default(int32_t sig) {
    struct sigaction dfl;
    memset(&dfl, 0, sizeof(dfl));
    dfl.sa_handler = SIG_DFL;
    (void)sigemptyset(&dfl.sa_mask);
    return sigaction((int)sig, &dfl, NULL);
}

static int32_t aspf_sig_restore_one_locked(int32_t sig) {
    if (!aspf_sig_valid(sig)) {
        return -EINVAL;
    }
    sigset_t prev_mask;
    int masked = aspf_sig_block_all(&prev_mask);
    uint32_t prev_state = aspf_sig_slot_lock(sig);
    if (prev_state == ASPF_SIG_INSTALLED) {
        struct sigaction prev = g_sig_prev[sig];
        if (sigaction((int)sig, &prev, NULL) != 0) {
            int err = errno;
            atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_INSTALLED, memory_order_release);
            aspf_sig_unblock_restore(masked, &prev_mask);
            return -err;
        }
    } else {
        // Leave a handler already restored by a concurrent `restore_async` intact
        // instead of blindly overwriting it with `SIG_DFL`.
        struct sigaction cur;
        memset(&cur, 0, sizeof(cur));
        if (sigaction((int)sig, NULL, &cur) == 0 && aspf_sig_is_trampoline(&cur)) {
            if (aspf_sig_set_default(sig) != 0) {
                int err = errno;
                atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_EMPTY, memory_order_release);
                aspf_sig_unblock_restore(masked, &prev_mask);
                return -err;
            }
        }
    }
    atomic_store_explicit(&g_sig_handlers[sig], 0u, memory_order_release);
    atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_EMPTY, memory_order_release);
    aspf_sig_unblock_restore(masked, &prev_mask);
    return 0;
}

static int32_t aspf_sig_install_one_locked(int32_t sig, aspf_sig_handler_fn handler) {
    if (!aspf_sig_valid(sig)) {
        return -EINVAL;
    }
    if (handler == NULL) {
        return aspf_sig_restore_one_locked(sig);
    }
    sigset_t prev_mask;
    int masked = aspf_sig_block_all(&prev_mask);
    uint32_t prev_state = aspf_sig_slot_lock(sig);
    uintptr_t prev_fn = atomic_load_explicit(&g_sig_handlers[sig], memory_order_relaxed);

    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_sigaction = aspf_sig_trampoline;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK | SA_NODEFER;
    (void)sigemptyset(&sa.sa_mask);

    // Publish `handler` before installing the trampoline so another thread taking
    // the signal immediately observes it; the slot stays `ASPF_SIG_BUSY` until
    // `sigaction` completes and `g_sig_prev[sig]` is saved.
    atomic_store_explicit(&g_sig_handlers[sig], (uintptr_t)handler, memory_order_release);
    if (prev_state == ASPF_SIG_EMPTY) {
        struct sigaction old;
        memset(&old, 0, sizeof(old));
        if (sigaction((int)sig, &sa, &old) != 0) {
            int err = errno;
            atomic_store_explicit(&g_sig_handlers[sig], prev_fn, memory_order_release);
            atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_EMPTY, memory_order_release);
            aspf_sig_unblock_restore(masked, &prev_mask);
            return -err;
        }
        g_sig_prev[sig] = old;
    } else {
        if (sigaction((int)sig, &sa, NULL) != 0) {
            int err = errno;
            atomic_store_explicit(&g_sig_handlers[sig], prev_fn, memory_order_release);
            atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_INSTALLED, memory_order_release);
            aspf_sig_unblock_restore(masked, &prev_mask);
            return -err;
        }
    }
    atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_INSTALLED, memory_order_release);
    aspf_sig_unblock_restore(masked, &prev_mask);
    return 0;
}

int32_t aspf_sig_install_one(int32_t sig, aspf_sig_handler_fn handler) {
    pthread_mutex_lock(&g_sig_mu);
    int32_t rc = aspf_sig_install_one_locked(sig, handler);
    pthread_mutex_unlock(&g_sig_mu);
    return rc;
}

int32_t aspf_sig_restore_one(int32_t sig) {
    pthread_mutex_lock(&g_sig_mu);
    int32_t rc = aspf_sig_restore_one_locked(sig);
    pthread_mutex_unlock(&g_sig_mu);
    return rc;
}

int32_t aspf_sig_install(aspf_sig_handler_fn handler) {
    static const int32_t sigs[] = { SIGSEGV, SIGBUS, SIGILL, SIGFPE, SIGTRAP };
    const size_t count = sizeof(sigs) / sizeof(sigs[0]);
    pthread_mutex_lock(&g_sig_mu);
    int32_t rc = 0;
    for (size_t i = 0; i < count; ++i) {
        rc = aspf_sig_install_one_locked(sigs[i], handler);
        if (rc != 0) {
            if (handler != NULL) {
                for (size_t j = 0; j < i; ++j) {
                    (void)aspf_sig_restore_one_locked(sigs[j]);
                }
            }
            break;
        }
    }
    pthread_mutex_unlock(&g_sig_mu);
    return rc;
}

void aspf_sig_restore_async(int32_t sig) {
    if (!aspf_sig_valid(sig)) {
        return;
    }
    int saved_errno = errno;
    sigset_t prev_mask;
    int masked = aspf_sig_block_all(&prev_mask);
    uint32_t prev_state = aspf_sig_slot_lock(sig);
    if (prev_state == ASPF_SIG_INSTALLED) {
        struct sigaction prev = g_sig_prev[sig];
        if (aspf_sig_is_trampoline(&prev) || sigaction((int)sig, &prev, NULL) != 0) {
            (void)aspf_sig_set_default(sig);
        }
    } else {
        // Serialized by `aspf_sig_slot_lock`: do not overwrite a previously restored
        // handler with `SIG_DFL`; only reset to `SIG_DFL` if our trampoline is still
        // installed (preventing an unhandled synchronous fault loop).
        struct sigaction cur;
        memset(&cur, 0, sizeof(cur));
        if (sigaction((int)sig, NULL, &cur) == 0 && aspf_sig_is_trampoline(&cur)) {
            (void)aspf_sig_set_default(sig);
        }
    }
    atomic_store_explicit(&g_sig_handlers[sig], 0u, memory_order_release);
    atomic_store_explicit(&g_sig_state[sig], ASPF_SIG_EMPTY, memory_order_release);
    aspf_sig_unblock_restore(masked, &prev_mask);
    errno = saved_errno;
}

static uint64_t        g_extra_probe_begin[ASPF_EXTRA_PROBE_RANGES];
static uint64_t        g_extra_probe_end[ASPF_EXTRA_PROBE_RANGES];
static _Atomic uint32_t g_extra_probe_count = 0u;

int32_t aspf_sig_register_probe_range(uint64_t begin, uint64_t end) {
    uint64_t b = begin & 0x0000FFFFFFFFFFFFull;
    uint64_t e = end & 0x0000FFFFFFFFFFFFull;
    if (b == 0u || e <= b) {
        return -1;
    }
    uint64_t p_begin = 0;
    uint64_t p_end = 0;
    aspf_asm_probe_bounds(&p_begin, &p_end);
    p_begin &= 0x0000FFFFFFFFFFFFull;
    p_end &= 0x0000FFFFFFFFFFFFull;
    if (p_begin != 0u && b == p_begin && e == p_end) {
        return 0;
    }
    pthread_mutex_lock(&g_sig_mu);
    uint32_t n = atomic_load_explicit(&g_extra_probe_count, memory_order_relaxed);
    if (n > (uint32_t)ASPF_EXTRA_PROBE_RANGES) {
        n = (uint32_t)ASPF_EXTRA_PROBE_RANGES;
    }
    for (uint32_t i = 0; i < n; ++i) {
        if (g_extra_probe_begin[i] == b && g_extra_probe_end[i] == e) {
            pthread_mutex_unlock(&g_sig_mu);
            return 0;
        }
    }
    if (n >= (uint32_t)ASPF_EXTRA_PROBE_RANGES) {
        pthread_mutex_unlock(&g_sig_mu);
        return -1;
    }
    g_extra_probe_begin[n] = b;
    g_extra_probe_end[n] = e;
    atomic_store_explicit(&g_extra_probe_count, n + 1u, memory_order_release);
    pthread_mutex_unlock(&g_sig_mu);
    return 0;
}

int32_t aspf_sig_is_probe_pc(uint64_t pc) {
    uint64_t clean_pc = pc & 0x0000FFFFFFFFFFFFull;
    uint64_t begin = 0;
    uint64_t end = 0;
    aspf_asm_probe_bounds(&begin, &end);
    begin &= 0x0000FFFFFFFFFFFFull;
    end &= 0x0000FFFFFFFFFFFFull;
    if (begin != 0u && clean_pc >= begin && clean_pc < end) {
        return 1;
    }
    uint32_t n = atomic_load_explicit(&g_extra_probe_count, memory_order_acquire);
    if (n > (uint32_t)ASPF_EXTRA_PROBE_RANGES) {
        n = (uint32_t)ASPF_EXTRA_PROBE_RANGES;
    }
    for (uint32_t i = 0; i < n; ++i) {
        if (clean_pc >= g_extra_probe_begin[i] && clean_pc < g_extra_probe_end[i]) {
            return 1;
        }
    }
    return 0;
}

int32_t aspf_sig_probe_fixup(uint64_t *ss_regs) {
    if (ss_regs == NULL) {
        return 0;
    }
    if (aspf_sig_is_probe_pc(ss_regs[32]) != 0) {
        ss_regs[0] = 1u;
        ss_regs[32] = ss_regs[30];
        return 1;
    }
    return 0;
}

int32_t aspf_sig_emulate_lse2_align(uint64_t *ss_regs, uint32_t esr) {
#if defined(__aarch64__) && defined(__APPLE__)
    if (ss_regs == NULL) {
        return 0;
    }
    uint32_t ec = (esr >> 26u) & 0x3Fu;
    uint32_t dfsc = esr & 0x3Fu;
    if ((ec != 0x24u && ec != 0x25u) || dfsc != 0x21u) {
        return 0;
    }
    uint64_t raw_pc = ss_regs[32];
    uint64_t pc = raw_pc & 0x0000FFFFFFFFFFFFull;
    if (pc < 0x10000ull || (pc & 3u) != 0u) {
        return 0;
    }
    uint64_t insn_u64 = 0;
    if (aspf_asm_probe_ld32(pc, &insn_u64) != 0) {
        return 0;
    }
    uint32_t insn = (uint32_t)insn_u64;
#if TARGET_OS_OSX
    // Another thread may have concurrently patched this LSE2 instruction to
    // `b island` while our SIGBUS was being delivered: retry at the same `pc`
    // so we execute the exact-TSO island (mirrors `signals.rs`). An
    // unconditional `b` performs no memory access and cannot raise DFSC=0x21.
    if ((insn & 0xFC000000u) == 0x14000000u) {
        atomic_thread_fence(memory_order_acquire);
        sys_icache_invalidate((void *)(uintptr_t)pc, 4u);
        return 1;
    }
#endif
    uint32_t size = (insn >> 30u) & 3u;
    if (size == 0u) {
        return 0;
    }
    uint32_t bytes = 1u << size;
    uint32_t rn = (insn >> 5u) & 31u;
    uint32_t rt = insn & 31u;
    int is_store = 0;
    uint64_t disp = 0;
    if ((insn & 0x3FFFFC00u) == 0x38BFC000u) {
        // LDAPR{H,} Wt|Xt, [Xn|SP]
        is_store = 0;
    } else if ((insn & 0x3FFFFC00u) == 0x089FFC00u) {
        // STLR{H,} Wt|Xt, [Xn|SP]
        is_store = 1;
    } else if ((insn & 0x3FE00C00u) == 0x19400000u) {
        // LDAPUR{H,} Wt|Xt, [Xn|SP, #imm9]
        is_store = 0;
        uint32_t raw9 = (insn >> 12u) & 0x1FFu;
        disp = ((raw9 & 0x100u) != 0u) ? ((uint64_t)raw9 | 0xFFFFFFFFFFFFFE00ull) : (uint64_t)raw9;
    } else if ((insn & 0x3FE00C00u) == 0x19000000u) {
        // STLUR{H,} Wt|Xt, [Xn|SP, #imm9]
        is_store = 1;
        uint32_t raw9 = (insn >> 12u) & 0x1FFu;
        disp = ((raw9 & 0x100u) != 0u) ? ((uint64_t)raw9 | 0xFFFFFFFFFFFFFE00ull) : (uint64_t)raw9;
    } else {
        return 0;
    }
    int wnr = ((esr & (1u << 6u)) != 0u) ? 1 : 0;
    if (wnr != is_store) {
        return 0;
    }
    // rn == 31 selects SP (ss_regs[31]); x0..x30 live at ss_regs[0..30].
    uint64_t ea = ss_regs[rn] + disp;
    uint64_t ea_clean = ea & 0x0000FFFFFFFFFFFFull;
    if (ea_clean < 0x10000ull || ea_clean > 0x00007FFFFFFFFFFFull - (uint64_t)bytes) {
        return 0;
    }
    if (!is_store) {
        uint64_t val = 0;
        for (uint32_t i = 0; i < bytes; ++i) {
            uint64_t b = 0;
            if (aspf_asm_probe_ld8(ea + (uint64_t)i, &b) != 0) {
                return 0;
            }
            val |= (b & 0xFFull) << (i * 8u);
        }
        atomic_thread_fence(memory_order_acquire);
        // rt == 31 selects WZR/XZR (discard value; never overwrite SP).
        if (rt < 31u) {
            ss_regs[rt] = val;
        }
    } else {
        // rt == 31 selects WZR/XZR (0), never SP (ss_regs[31]).
        uint64_t val = (rt < 31u) ? ss_regs[rt] : 0ull;
        uint8_t buf[8];
        for (uint32_t i = 0; i < bytes; ++i) {
            buf[i] = (uint8_t)((val >> (i * 8u)) & 0xFFull);
        }
        uint64_t last_ea = ea + (uint64_t)(bytes - 1u);
        if (((ea_clean ^ (last_ea & 0x0000FFFFFFFFFFFFull)) & ~0xFFFull) != 0ull) {
            // Crossing a 4 KiB page boundary: verify both pages are readable first,
            // and roll back byte 0 if the upper page rejects writes (e.g. RW -> RO).
            uint64_t orig0 = 0;
            uint64_t dummy = 0;
            if (aspf_asm_probe_ld8(ea, &orig0) != 0 ||
                aspf_asm_probe_ld8(last_ea, &dummy) != 0) {
                return 0;
            }
            atomic_thread_fence(memory_order_release);
            if (aspf_asm_probe_st8(ea, buf[0]) != 0) {
                return 0;
            }
            if (aspf_asm_probe_st8(last_ea, buf[bytes - 1u]) != 0) {
                (void)aspf_asm_probe_st8(ea, (uint8_t)orig0);
                return 0;
            }
            for (uint32_t i = 1u; i + 1u < bytes; ++i) {
                if (aspf_asm_probe_st8(ea + (uint64_t)i, buf[i]) != 0) {
                    return 0;
                }
            }
        } else {
            atomic_thread_fence(memory_order_release);
            for (uint32_t i = 0; i < bytes; ++i) {
                if (aspf_asm_probe_st8(ea + (uint64_t)i, buf[i]) != 0) {
                    return 0;
                }
            }
        }
    }
    ss_regs[32] = (raw_pc & 0xFFFF000000000000ull) | ((pc + 4ull) & 0x0000FFFFFFFFFFFFull);
    (void)atomic_fetch_add_explicit(&g_lse2_traps, 1ull, memory_order_relaxed);
#if TARGET_OS_OSX
    (void)aspf_lse2_try_patch(pc, insn);
#endif
    return 1;
#else
    (void)ss_regs;
    (void)esr;
    return 0;
#endif
}

void aspf_sig_with_trap_frame(
    aspf_sig_trap_frame_cb cb,
    uint64_t *io,
    void (*trap_thunk)(uint64_t),
    uint64_t (*jit_thunk)(uint64_t)
) {
    if (cb == NULL || io == NULL) {
        return;
    }
    _Alignas(16) uint8_t frame[512];
    cb((uint64_t)(uintptr_t)frame, (uint64_t)(uintptr_t)io, trap_thunk, jit_thunk);
}

typedef struct {
    uint64_t trap_addr;
    uint64_t prev_trap;
    uint64_t *tls_slot;
    uint64_t code_addr;
    uint64_t cpu_addr;
    uint64_t result;
    uint32_t arm_mode;
} aspf_fast_jit_pkt_t;

static void aspf_fast_jit_thunk(uint64_t arg) {
    aspf_fast_jit_pkt_t *p = (aspf_fast_jit_pkt_t *)(uintptr_t)arg;
    uint8_t *t = (uint8_t *)(uintptr_t)p->trap_addr;
    uint64_t *tls_slot = p->tls_slot;
    atomic_store_explicit((_Atomic uint32_t *)(t + 0x110u), p->arm_mode, memory_order_relaxed);
    atomic_signal_fence(memory_order_seq_cst);
    *tls_slot = p->trap_addr;
    atomic_signal_fence(memory_order_seq_cst);
    uint64_t (*fn)(uint64_t) = NULL;
    uintptr_t raw = (uintptr_t)p->code_addr;
    memcpy(&fn, &raw, sizeof(fn));
    uint64_t rv = fn(p->cpu_addr);
    atomic_signal_fence(memory_order_seq_cst);
    *tls_slot = p->prev_trap;
    atomic_signal_fence(memory_order_seq_cst);
    atomic_store_explicit((_Atomic uint32_t *)(t + 0x110u), 0u, memory_order_relaxed);
    p->result = rv;
}

int32_t aspf_sig_call_jit_fast(
    uint64_t trap_addr,
    uint64_t sig_mask,
    uint64_t code_addr,
    uint64_t cpu_addr,
    uint64_t regs_out,
    uint64_t xmm_out,
    uint64_t *io_out
) {
    if (io_out == NULL) {
        return 3;
    }
    if (trap_addr == 0u || code_addr == 0u) {
        io_out[0] = 1u;
        return 3;
    }
    if ((trap_addr & 15u) != 0u || (regs_out & 7u) != 0u || (xmm_out & 15u) != 0u) {
        io_out[0] = 2u;
        return 3;
    }
    if (trap_addr > UINT64_MAX - 0x170u
        || (regs_out != 0u && regs_out > UINT64_MAX - 272u)
        || (xmm_out != 0u && xmm_out > UINT64_MAX - 256u))
    {
        io_out[0] = 4u;
        return 3;
    }
    uint64_t life = atomic_load_explicit(&g_global_slots[13], memory_order_acquire);
    if ((life & (1ull | sig_mask)) != sig_mask) {
        io_out[0] = 5u;
        return 3;
    }
    uint64_t *tls_slot = &g_tls_fast[12];
    uint64_t prev_trap = *tls_slot;
    if (__builtin_expect(prev_trap != 0u, 0)) {
        uint64_t cur = prev_trap;
        for (uint32_t depth = 0u; cur != 0u; ++depth) {
            if (cur == trap_addr) {
                io_out[0] = 6u;
                return 3;
            }
            if ((cur & 15u) != 0u || depth >= 1024u) {
                io_out[0] = 7u;
                return 3;
            }
            uint64_t next = 0u;
            memcpy(&next, (const uint8_t *)(uintptr_t)cur + 0x100u, sizeof(next));
            cur = next;
        }
    }
    uint8_t *t = (uint8_t *)(uintptr_t)trap_addr;
    *(uint64_t *)(t + 0x100u) = prev_trap;
    *(uint64_t *)(t + 0x108u) = sig_mask;
    *(uint64_t *)(t + 0x160u) = regs_out;
    *(uint64_t *)(t + 0x168u) = xmm_out;
    atomic_store_explicit((_Atomic uint32_t *)(t + 0x110u), 0u, memory_order_relaxed);
    atomic_store_explicit((_Atomic uint32_t *)(t + 0x114u), 0u, memory_order_relaxed);
    aspf_fast_jit_pkt_t pkt;
    pkt.trap_addr = trap_addr;
    pkt.prev_trap = prev_trap;
    pkt.tls_slot = tls_slot;
    pkt.code_addr = code_addr;
    pkt.cpu_addr = cpu_addr;
    pkt.result = 0u;
    pkt.arm_mode = (regs_out != 0u || xmm_out != 0u) ? 3u : 1u;
    uint64_t landed = aspf_asm_anchor_enter(
        (aspf_anchor_t *)(uintptr_t)trap_addr,
        aspf_fast_jit_thunk,
        (uint64_t)(uintptr_t)&pkt
    );
    if (__builtin_expect(landed == 0u, 1)) {
        io_out[0] = pkt.result;
        return 1;
    }
    aspf_mem_release_held_atomic_stripes();
    atomic_store_explicit((_Atomic uint32_t *)(t + 0x110u), 0u, memory_order_release);
    g_tls_fast[12] = prev_trap;
    uint32_t valid = atomic_load_explicit((_Atomic uint32_t *)(t + 0x114u), memory_order_acquire);
    if (valid != 1u || landed != 0x50534947464C5431ULL) {
        io_out[0] = 8u;
        io_out[1] = landed;
        return 3;
    }
    uint32_t fsig = 0u, fesr = 0u, fkind = 0u;
    uint64_t faddr = 0u, fpc = 0u;
    memcpy(&fsig, t + 0x118u, sizeof(fsig));
    memcpy(&fesr, t + 0x11Cu, sizeof(fesr));
    memcpy(&fkind, t + 0x124u, sizeof(fkind));
    memcpy(&faddr, t + 0x128u, sizeof(faddr));
    memcpy(&fpc, t + 0x130u, sizeof(fpc));
    io_out[0] = (uint64_t)fsig;
    io_out[1] = faddr;
    io_out[2] = (uint64_t)fesr;
    io_out[3] = fpc;
    io_out[4] = (uint64_t)fkind;
    return 2;
}

int32_t aspf_sig_raise(int32_t sig) {
    if (raise((int)sig) != 0) {
        return -errno;
    }
    return 0;
}

// ---------------------------------------------------------------------------
// 8. Static AOT module descriptor registry
// ---------------------------------------------------------------------------
enum { ASPF_STATIC_AOT_INLINE_CAP = 512 };

static pthread_mutex_t g_saot_mu = PTHREAD_MUTEX_INITIALIZER;
static uint64_t        g_saot_inline[ASPF_STATIC_AOT_INLINE_CAP];
static uint64_t       *g_saot_heap = NULL;
static uint32_t        g_saot_cap = ASPF_STATIC_AOT_INLINE_CAP;
static uint32_t        g_saot_count = 0;

__attribute__((visibility("hidden"))) _Atomic uintptr_t aspf_saot_host_xfer_ptr = 0;

#if !(defined(__aarch64__) && defined(__APPLE__))
__attribute__((visibility("default"), used))
void port_static_aot_host_xfer(void) {
    uintptr_t raw = atomic_load_explicit(&aspf_saot_host_xfer_ptr, memory_order_acquire);
    if (raw == 0u) {
        fputs("aspf: port_static_aot_host_xfer called before handler was installed\n", stderr);
        abort();
    }
    void (*fn)(void) = NULL;
    memcpy(&fn, &raw, sizeof(fn));
    fn();
}
#endif

static inline uint64_t *aspf_saot_buf(void) {
    return (g_saot_heap != NULL) ? g_saot_heap : g_saot_inline;
}

__attribute__((visibility("default"), used))
void port_static_aot_register_desc(const void *desc) {
    if (desc == NULL) {
        return;
    }
    uint64_t addr = (uint64_t)(uintptr_t)desc;
    pthread_mutex_lock(&g_saot_mu);
    uint64_t *buf = aspf_saot_buf();
    int dup = 0;
    for (uint32_t i = 0; i < g_saot_count; ++i) {
        if (buf[i] == addr) {
            dup = 1;
            break;
        }
    }
    if (!dup) {
        if (g_saot_count == g_saot_cap) {
            if (g_saot_cap > UINT32_MAX / 2u) {
                pthread_mutex_unlock(&g_saot_mu);
                fputs("aspf: static AOT descriptor registry capacity overflow\n", stderr);
                abort();
            }
            uint32_t new_cap = g_saot_cap * 2u;
            if ((size_t)new_cap > SIZE_MAX / sizeof(uint64_t)) {
                pthread_mutex_unlock(&g_saot_mu);
                fputs("aspf: static AOT descriptor registry size overflow\n", stderr);
                abort();
            }
            uint64_t *nb = NULL;
            if (g_saot_heap == NULL) {
                nb = (uint64_t *)malloc((size_t)new_cap * sizeof(uint64_t));
                if (nb != NULL) {
                    memcpy(nb, g_saot_inline, (size_t)g_saot_count * sizeof(uint64_t));
                }
            } else {
                nb = (uint64_t *)realloc(g_saot_heap, (size_t)new_cap * sizeof(uint64_t));
            }
            if (nb == NULL) {
                pthread_mutex_unlock(&g_saot_mu);
                fputs("aspf: out of memory growing static AOT descriptor registry\n", stderr);
                abort();
            }
            g_saot_heap = nb;
            g_saot_cap = new_cap;
            buf = nb;
        }
        buf[g_saot_count++] = addr;
    }
    pthread_mutex_unlock(&g_saot_mu);
}

static void (*volatile g_saot_keep_register)(const void *) = port_static_aot_register_desc;
static void (*volatile g_saot_keep_host_xfer)(void) = port_static_aot_host_xfer;

void aspf_static_aot_set_host_xfer(aspf_static_aot_host_xfer_fn fn) {
    (void)g_saot_keep_host_xfer;
    atomic_store_explicit(&aspf_saot_host_xfer_ptr, (uintptr_t)fn, memory_order_release);
}

__attribute__((visibility("default"), used))
uint64_t port_static_aot_host_xfer_addr(void) {
    void (*fn)(void) = g_saot_keep_host_xfer;
    return (uint64_t)(uintptr_t)fn;
}

uint32_t aspf_static_aot_count(void) {
    (void)g_saot_keep_register;
    (void)g_saot_keep_host_xfer;
    pthread_mutex_lock(&g_saot_mu);
    uint32_t n = g_saot_count;
    pthread_mutex_unlock(&g_saot_mu);
    return n;
}

uint64_t aspf_static_aot_get(uint32_t idx) {
    pthread_mutex_lock(&g_saot_mu);
    uint64_t v = (idx < g_saot_count) ? aspf_saot_buf()[idx] : 0u;
    pthread_mutex_unlock(&g_saot_mu);
    return v;
}

int32_t aspf_static_aot_dlopen(const uint8_t *path, uint64_t path_len) {
    (void)g_saot_keep_register;
    (void)g_saot_keep_host_xfer;
#if defined(__APPLE__)
    char buf[4096];
    if (path == NULL || path_len == 0 || path_len >= sizeof(buf)) {
        errno = EINVAL;
        return 0;
    }
    if (memchr(path, '\0', (size_t)path_len) != NULL) {
        errno = EINVAL;
        return 0;
    }
    memcpy(buf, path, (size_t)path_len);
    buf[path_len] = '\0';
    void *handle = dlopen(buf, RTLD_NOW | RTLD_LOCAL);
    return handle != NULL ? 1 : 0;
#else
    (void)path;
    (void)path_len;
    errno = ENOSYS;
    return 0;
#endif
}

uint64_t aspf_static_aot_exe_path(uint8_t *out_buf, uint64_t cap) {
    if (out_buf == NULL || cap < 2) {
        return 0;
    }
#if defined(__APPLE__)
    uint32_t sz = (cap > UINT32_MAX) ? UINT32_MAX : (uint32_t)cap;
    if (_NSGetExecutablePath((char *)out_buf, &sz) != 0) {
        return 0;
    }
    return (uint64_t)strnlen((const char *)out_buf, (size_t)cap);
#else
    ssize_t n = readlink("/proc/self/exe", (char *)out_buf, (size_t)(cap - 1));
    if (n <= 0) {
        return 0;
    }
    out_buf[n] = '\0';
    return (uint64_t)n;
#endif
}

// The CLI prepares explicit child descriptors from the same TLS batch.
#include "local_channels.inc"

#include "virtual_acl.inc"
