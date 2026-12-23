#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "guest_mem.h"

#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#if !defined(__aarch64__) && !defined(__arm__) && !defined(__x86_64__) && !defined(__i386__)
#include <sched.h>
#endif

#if defined(__APPLE__)
#include <TargetConditionals.h>
#include <dlfcn.h>
#include <libkern/OSCacheControl.h>
#include <mach-o/dyld.h>
#include <sys/ucontext.h>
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

#if defined(__APPLE__) && defined(__aarch64__)
_Static_assert(_Alignof(struct __darwin_arm_thread_state64) >= _Alignof(uint64_t), "ss align");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __x) == 0, "ss.__x offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __fp) == 29u * 8u, "ss.__fp offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __lr) == 30u * 8u, "ss.__lr offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __sp) == 31u * 8u, "ss.__sp offset");
_Static_assert(offsetof(struct __darwin_arm_thread_state64, __pc) == 32u * 8u, "ss.__pc offset");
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

int32_t aspf_mem_last_errno(void) {
    return (int32_t)errno;
}

// ---------------------------------------------------------------------------
// 2. Atomics (aligned C11/CASPAL + striped mutex fallback for misaligned)
// ---------------------------------------------------------------------------
#define ASPF_STRIPE_COUNT 64u
#define ASPF_MTX_INIT_1 PTHREAD_MUTEX_INITIALIZER
#define ASPF_MTX_INIT_4 ASPF_MTX_INIT_1, ASPF_MTX_INIT_1, ASPF_MTX_INIT_1, ASPF_MTX_INIT_1
#define ASPF_MTX_INIT_16 ASPF_MTX_INIT_4, ASPF_MTX_INIT_4, ASPF_MTX_INIT_4, ASPF_MTX_INIT_4
#define ASPF_MTX_INIT_64 ASPF_MTX_INIT_16, ASPF_MTX_INIT_16, ASPF_MTX_INIT_16, ASPF_MTX_INIT_16

static pthread_mutex_t g_atomic_stripes[ASPF_STRIPE_COUNT] = { ASPF_MTX_INIT_64 };

static inline void aspf_stripes_lock(uint64_t addr, size_t size, uint32_t *out_s0, uint32_t *out_s1) {
    uint32_t s0 = (uint32_t)((addr >> 6u) & (ASPF_STRIPE_COUNT - 1u));
    uint32_t s1 = (uint32_t)(((addr + (uint64_t)(size - 1u)) >> 6u) & (ASPF_STRIPE_COUNT - 1u));
    if (s0 > s1) {
        uint32_t tmp = s0;
        s0 = s1;
        s1 = tmp;
    }
    pthread_mutex_lock(&g_atomic_stripes[s0]);
    if (s1 != s0) {
        pthread_mutex_lock(&g_atomic_stripes[s1]);
    }
    *out_s0 = s0;
    *out_s1 = s1;
}

static inline void aspf_stripes_unlock(uint32_t s0, uint32_t s1) {
    if (s1 != s0) {
        pthread_mutex_unlock(&g_atomic_stripes[s1]);
    }
    pthread_mutex_unlock(&g_atomic_stripes[s0]);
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

int32_t aspf_mem_vm_free(uint64_t addr, uint64_t len) {
    if (addr == 0 || len == 0) {
        return -EINVAL;
    }
    if (munmap((void *)(uintptr_t)addr, (size_t)len) != 0) {
        return -errno;
    }
    return 0;
}

uint64_t aspf_mem_page_size(void) {
    long ps = sysconf(_SC_PAGESIZE);
    return (ps > 0) ? (uint64_t)ps : 4096u;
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

static void aspf_cpu_yield(void) {
#if defined(__aarch64__) || defined(__arm__)
    __asm__ volatile("yield" ::: "memory");
#elif defined(__x86_64__) || defined(__i386__)
    __asm__ volatile("pause" ::: "memory");
#else
    (void)sched_yield();
#endif
}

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

int32_t aspf_sig_probe_fixup(uint64_t *ss_regs) {
    if (ss_regs == NULL) {
        return 0;
    }
    uint64_t pc = ss_regs[32] & 0x0000FFFFFFFFFFFFull;
    uint64_t begin = 0;
    uint64_t end = 0;
    aspf_asm_probe_bounds(&begin, &end);
    if (pc >= begin && pc < end) {
        ss_regs[0] = 1u;
        ss_regs[32] = ss_regs[30];
        return 1;
    }
    return 0;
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
enum { ASPF_STATIC_AOT_MAX = 512 };

static pthread_mutex_t g_saot_mu = PTHREAD_MUTEX_INITIALIZER;
static uint64_t        g_saot_descs[ASPF_STATIC_AOT_MAX];
static uint32_t        g_saot_count = 0;

__attribute__((visibility("default"), used))
void port_static_aot_register_desc(const void *desc) {
    if (desc == NULL) {
        return;
    }
    uint64_t addr = (uint64_t)(uintptr_t)desc;
    pthread_mutex_lock(&g_saot_mu);
    int dup = 0;
    for (uint32_t i = 0; i < g_saot_count; ++i) {
        if (g_saot_descs[i] == addr) {
            dup = 1;
            break;
        }
    }
    if (!dup && g_saot_count < ASPF_STATIC_AOT_MAX) {
        g_saot_descs[g_saot_count++] = addr;
    }
    pthread_mutex_unlock(&g_saot_mu);
}

static void (*volatile g_saot_keep_register)(const void *) = port_static_aot_register_desc;

uint32_t aspf_static_aot_count(void) {
    (void)g_saot_keep_register;
    pthread_mutex_lock(&g_saot_mu);
    uint32_t n = g_saot_count;
    pthread_mutex_unlock(&g_saot_mu);
    return n;
}

uint64_t aspf_static_aot_get(uint32_t idx) {
    pthread_mutex_lock(&g_saot_mu);
    uint64_t v = (idx < g_saot_count) ? g_saot_descs[idx] : 0u;
    pthread_mutex_unlock(&g_saot_mu);
    return v;
}

int32_t aspf_static_aot_dlopen(const uint8_t *path, uint64_t path_len) {
    (void)g_saot_keep_register;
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
