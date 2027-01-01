#if !__has_feature(objc_arc)
#error "metal4_bridge.m must be compiled with -fobjc-arc"
#endif

#include "metal4_bridge.h"

#include <TargetConditionals.h>
#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <Foundation/Foundation.h>
#include <Metal/Metal.h>
#include <MetalFX/MetalFX.h>
#include <QuartzCore/CAMetalLayer.h>
#include <dispatch/dispatch.h>
#include <mach/mach.h>
#include <malloc/malloc.h>
#include <math.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <time.h>

#if TARGET_OS_OSX
#include <IOKit/IOKitLib.h>
#elif TARGET_OS_IPHONE
#include <os/proc.h>
#endif

extern void *objc_autoreleasePoolPush(void);
extern void  objc_autoreleasePoolPop(void *pool);

// ---------------------------------------------------------------------------
// Cached OS availability (macOS/iOS 26.0, 26.4 & 27.0) and selector cache
// ---------------------------------------------------------------------------
// Bit 0: initialized; bit 1: macOS/iOS 26.0; bit 2: macOS/iOS 27.0;
// bit 3: macOS/iOS 26.4.
static _Atomic uint32_t g_aspf_avail_bits = 0u;

static __attribute__((noinline)) uint32_t aspf_init_avail_bits(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        uint32_t bits = 1u;
        if (@available(macOS 26.0, iOS 26.0, *)) {
            bits |= (1u << 1);
        }
        if (@available(macOS 27.0, iOS 27.0, *)) {
            bits |= (1u << 2);
        }
        if (@available(macOS 26.4, iOS 26.4, *)) {
            bits |= (1u << 3);
        }
        atomic_store_explicit(&g_aspf_avail_bits, bits, memory_order_release);
    });
    return atomic_load_explicit(&g_aspf_avail_bits, memory_order_acquire);
}

static inline uint32_t aspf_avail_bits(void) {
    uint32_t bits = atomic_load_explicit(&g_aspf_avail_bits, memory_order_acquire);
    return __builtin_expect(bits != 0u, 1) ? bits : aspf_init_avail_bits();
}

static inline BOOL aspf_has_mtl26(void) {
    return (aspf_avail_bits() & (1u << 1)) != 0u;
}

static inline BOOL aspf_has_mtl264(void) {
    return (aspf_avail_bits() & (1u << 3)) != 0u;
}

static inline BOOL aspf_has_mtl27(void) {
    return (aspf_avail_bits() & (1u << 2)) != 0u;
}

int32_t aspf_mtl4_has_os_support(void) {
    return aspf_has_mtl26() ? 1 : 0;
}

#define ASPF_MTL_AVAIL_PUSH \
    _Pragma("clang diagnostic push") \
    _Pragma("clang diagnostic ignored \"-Wunguarded-availability-new\"")
#define ASPF_MTL_AVAIL_POP \
    _Pragma("clang diagnostic pop")

// Wait-free 4-way class-keyed cache for respondsToSelector: / isKindOfClass:.
// Each slot stores 0 (empty) or ((uintptr_t)cls | 1u | (yes ? 2u : 0u)).
// Keying by concrete object_getClass(obj) isolates distinct GPU device classes,
// GPUDebug/capture wrappers, and unrelated classes; >4 distinct classes fall
// through directly without thrashing slots 0..3.
typedef struct {
    _Atomic uintptr_t slots[4];
} aspf_cls_cache_t;

static inline void aspf_cls_cache_insert(aspf_cls_cache_t *cache, uintptr_t cls_bits, BOOL yes) {
    uintptr_t encoded = cls_bits | (uintptr_t)1u | (yes ? (uintptr_t)2u : (uintptr_t)0u);
    for (size_t i = 0u; i < 4u; ++i) {
        uintptr_t expected = 0u;
        if (atomic_compare_exchange_strong_explicit(
                &cache->slots[i], &expected, encoded,
                memory_order_relaxed, memory_order_relaxed)) {
            return;
        }
        if ((expected & ~(uintptr_t)3u) == cls_bits) {
            return;
        }
    }
}

static __attribute__((noinline)) BOOL aspf_responds_cached_slow(
    aspf_cls_cache_t *cache, __unsafe_unretained id obj, uintptr_t cls_bits, SEL sel
) {
    for (size_t i = 1u; i < 4u; ++i) {
        uintptr_t e = atomic_load_explicit(&cache->slots[i], memory_order_relaxed);
        if ((e & ~(uintptr_t)3u) == cls_bits) {
            return (e & (uintptr_t)2u) != 0u;
        }
    }
    BOOL yes = [obj respondsToSelector:sel];
    aspf_cls_cache_insert(cache, cls_bits, yes);
    return yes;
}

static inline BOOL aspf_responds_cached(aspf_cls_cache_t *cache, __unsafe_unretained id obj, SEL sel) {
    if (obj == nil) {
        return NO;
    }
    uintptr_t cls_bits = (uintptr_t)(__bridge const void *)object_getClass(obj);
    if (__builtin_expect(cls_bits == 0u || (cls_bits & (uintptr_t)3u) != 0u, 0)) {
        return [obj respondsToSelector:sel];
    }
    uintptr_t e0 = atomic_load_explicit(&cache->slots[0], memory_order_relaxed);
    if (__builtin_expect((e0 & ~(uintptr_t)3u) == cls_bits, 1)) {
        return (e0 & (uintptr_t)2u) != 0u;
    }
    return aspf_responds_cached_slow(cache, obj, cls_bits, sel);
}

static __attribute__((noinline)) BOOL aspf_is_fn_constants_slow(
    aspf_cls_cache_t *cache, __unsafe_unretained id obj, uintptr_t cls_bits
) {
    for (size_t i = 1u; i < 4u; ++i) {
        uintptr_t e = atomic_load_explicit(&cache->slots[i], memory_order_relaxed);
        if ((e & ~(uintptr_t)3u) == cls_bits) {
            return (e & (uintptr_t)2u) != 0u;
        }
    }
    BOOL yes = [obj isKindOfClass:[MTLFunctionConstantValues class]];
    aspf_cls_cache_insert(cache, cls_bits, yes);
    return yes;
}

static inline BOOL aspf_is_fn_constants(__unsafe_unretained id obj) {
    static aspf_cls_cache_t cache;
    if (obj == nil) {
        return NO;
    }
    uintptr_t cls_bits = (uintptr_t)(__bridge const void *)object_getClass(obj);
    if (__builtin_expect(cls_bits == 0u || (cls_bits & (uintptr_t)3u) != 0u, 0)) {
        return [obj isKindOfClass:[MTLFunctionConstantValues class]];
    }
    uintptr_t e0 = atomic_load_explicit(&cache.slots[0], memory_order_relaxed);
    if (__builtin_expect((e0 & ~(uintptr_t)3u) == cls_bits, 1)) {
        return (e0 & (uintptr_t)2u) != 0u;
    }
    return aspf_is_fn_constants_slow(&cache, obj, cls_bits);
}

#define ASPF_RESPONDS(obj, sel_name) ({ \
    static aspf_cls_cache_t _aspf_sc; \
    aspf_responds_cached(&_aspf_sc, (obj), @selector(sel_name)); \
})

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------
static inline aspf_mtl_t aspf_wrap(id obj) {
    if (obj == nil) {
        return 0;
    }
    return (aspf_mtl_t)(uintptr_t)CFBridgingRetain(obj);
}

static inline BOOL aspf_handle_opt_valid(aspf_mtl_t h) {
    return h == 0u || (h & 7u) == 0u;
}

static inline BOOL aspf_handle_req_valid(aspf_mtl_t h) {
    return h != 0u && (h & 7u) == 0u;
}

// Every handle returned by `aspf_wrap` is a heap-allocated Metal/CAMetalLayer/
// dispatch object (never a tagged NSNumber/NSString pointer), so valid handles
// are always 8-byte aligned on ARM64.
static inline id aspf_unwrap(aspf_mtl_t h) {
    if (h == 0u || (h & 7u) != 0u) {
        return nil;
    }
    return (__bridge id)(const void *)(uintptr_t)h;
}

static size_t aspf_copy_utf8_trunc(char *dst, uint32_t cap, const char *src, size_t len) {
    if (dst == NULL || cap == 0) {
        return 0;
    }
    if (src == NULL) {
        dst[0] = '\0';
        return 0;
    }
    size_t copy = len < (size_t)(cap - 1u) ? len : (size_t)(cap - 1u);
    if (len >= (size_t)cap) {
        while (copy > 0 && (((unsigned char)src[copy]) & 0xC0u) == 0x80u) {
            --copy;
        }
    }
    if (copy > 0) {
        memcpy(dst, src, copy);
    }
    dst[copy] = '\0';
    return copy;
}

static void aspf_write_err_cstr(char *err, uint32_t err_cap, const char *msg) {
    if (err == NULL || err_cap == 0) {
        return;
    }
    if (msg == NULL) {
        err[0] = '\0';
        return;
    }
    (void)aspf_copy_utf8_trunc(err, err_cap, msg, strlen(msg));
}

static void aspf_write_err_ns(char *err, uint32_t err_cap, NSError *ns_err, const char *fallback) {
    if (ns_err != nil) {
        NSString *desc = [ns_err localizedDescription];
        if (desc != nil) {
            const char *utf8 = [desc UTF8String];
            if (utf8 != NULL && utf8[0] != '\0') {
                aspf_write_err_cstr(err, err_cap, utf8);
                return;
            }
        }
    }
    aspf_write_err_cstr(err, err_cap, fallback);
}

static void aspf_write_err_ex(char *err, uint32_t err_cap, NSException *ex, const char *what) {
    if (err == NULL || err_cap == 0) {
        return;
    }
    NSString *msg = [NSString stringWithFormat:@"Objective-C exception in %s: %@ (%@)",
                     what, ex.name ?: @"NSException", ex.reason ?: @"no reason"];
    aspf_write_err_cstr(err, err_cap, [msg UTF8String]);
}

static inline NSString *aspf_nsstr_opt(const char *s) {
    if (s == NULL || s[0] == '\0') {
        return nil;
    }
    return [NSString stringWithUTF8String:s];
}

static inline BOOL aspf_cstr_nonempty(const char *s) {
    return s != NULL && s[0] != '\0';
}

static inline MTLResourceID aspf_resource_id_from_u64(uint64_t raw) {
    MTLResourceID rid;
    rid._impl = raw;
    return rid;
}

static BOOL aspf_has_gpu_debug_wrapper(id obj) {
    id cur = obj;
    SEL base_sel = @selector(baseObject);
    for (int depth = 0; depth < 8 && cur != nil; ++depth) {
        const char *cname = class_getName(object_getClass(cur));
        if (cname != NULL && strstr(cname, "GPUDebug") != NULL) {
            return YES;
        }
        if (![cur respondsToSelector:base_sel]) {
            break;
        }
        id next = ((id (*)(id, SEL))objc_msgSend)(cur, base_sel);
        if (next == nil || next == cur) {
            break;
        }
        cur = next;
    }
    return NO;
}

static MTLCompileOptions *aspf_make_compile_options(
    uint32_t lang_version, int32_t math_mode, int32_t round_to_zero,
    char *err, uint32_t err_cap
) {
    MTLCompileOptions *opts = [MTLCompileOptions new];
    if (opts == nil) {
        aspf_write_err_cstr(err, err_cap, "MTLCompileOptions allocation failed");
        return nil;
    }
    if (lang_version != 0) {
        if (lang_version == 0x40001u) {
            if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                opts.languageVersion = MTLLanguageVersion4_1;
            ASPF_MTL_AVAIL_POP } else {
                aspf_write_err_cstr(err, err_cap, "MSL 4.1 requires macOS 27.0 / iOS 27.0 or later");
                return nil;
            }
        } else if (lang_version == 0x40000u) {
            if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
                opts.languageVersion = MTLLanguageVersion4_0;
            ASPF_MTL_AVAIL_POP } else {
                aspf_write_err_cstr(err, err_cap, "MSL 4.0 requires macOS 26.0 / iOS 26.0 or later");
                return nil;
            }
        } else {
            opts.languageVersion = (MTLLanguageVersion)(NSUInteger)lang_version;
        }
    }
    if (@available(macOS 15.0, iOS 18.0, *)) {
        switch (math_mode) {
            case 0:
                opts.mathMode = MTLMathModeSafe;
                opts.mathFloatingPointFunctions = MTLMathFloatingPointFunctionsPrecise;
                break;
            case 1:
                opts.mathMode = MTLMathModeRelaxed;
                opts.mathFloatingPointFunctions = MTLMathFloatingPointFunctionsFast;
                break;
            case 2:
                opts.mathMode = MTLMathModeFast;
                opts.mathFloatingPointFunctions = MTLMathFloatingPointFunctionsFast;
                break;
            default:
                aspf_write_err_cstr(err, err_cap, "invalid math_mode (expected 0=safe, 1=relaxed, 2=fast)");
                return nil;
        }
    }
    if (round_to_zero != 0) {
        BOOL applied = NO;
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            if ([opts respondsToSelector:@selector(setFloatingPointConversionRoundingMode:)]) {
                opts.floatingPointConversionRoundingMode = MTLFloatingPointConversionRoundingModeTowardZero;
                applied = YES;
            }
        ASPF_MTL_AVAIL_POP }
        if (!applied) {
            aspf_write_err_cstr(err, err_cap, "floatingPointConversionRoundingMode requires macOS 27.0 / iOS 27.0 or later");
            return nil;
        }
    }
    return opts;
}

// ---------------------------------------------------------------------------
// Lifetime & ARC autorelease pool
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_retain(aspf_mtl_t obj) {
    return aspf_wrap(aspf_unwrap(obj));
}

void aspf_mtl_release(aspf_mtl_t obj) {
    if (obj == 0u || (obj & 7u) != 0u) {
        return;
    }
    id released = CFBridgingRelease((const void *)(uintptr_t)obj);
    (void)released;
}

uint64_t aspf_mtl_pool_push(void) {
    return (uint64_t)(uintptr_t)objc_autoreleasePoolPush();
}

void aspf_mtl_pool_pop(uint64_t token) {
    if (token == 0) {
        return;
    }
    objc_autoreleasePoolPop((void *)(uintptr_t)token);
}

// ---------------------------------------------------------------------------
// Dispatch semaphore
// ---------------------------------------------------------------------------
uint64_t aspf_disp_sem_create(int64_t value) {
    dispatch_semaphore_t sem = dispatch_semaphore_create((intptr_t)value);
    return aspf_wrap(sem);
}

int32_t aspf_disp_sem_signal(uint64_t sem_h) {
    dispatch_semaphore_t sem = (dispatch_semaphore_t)aspf_unwrap(sem_h);
    if (sem == nil) {
        return 0;
    }
    return dispatch_semaphore_signal(sem) != 0 ? 1 : 0;
}

int32_t aspf_disp_sem_wait_ns(uint64_t sem_h, uint64_t timeout_ns) {
    dispatch_semaphore_t sem = (dispatch_semaphore_t)aspf_unwrap(sem_h);
    if (sem == nil) {
        return -1;
    }
    dispatch_time_t deadline;
    if (timeout_ns == UINT64_MAX) {
        deadline = DISPATCH_TIME_FOREVER;
    } else if (timeout_ns == 0) {
        deadline = DISPATCH_TIME_NOW;
    } else {
        int64_t delta = timeout_ns > (uint64_t)INT64_MAX ? INT64_MAX : (int64_t)timeout_ns;
        deadline = dispatch_time(DISPATCH_TIME_NOW, delta);
    }
    return dispatch_semaphore_wait(sem, deadline) == 0 ? 0 : 1;
}

void aspf_disp_sem_release(uint64_t sem_h) {
    aspf_mtl_release(sem_h);
}

// ---------------------------------------------------------------------------
// ARC-managed pure-C _Atomic uint64_t slot box
// ---------------------------------------------------------------------------
@interface AspfAtomicBox : NSObject {
@public
    _Atomic uint64_t value;
}
@end

@implementation AspfAtomicBox
@end

static inline AspfAtomicBox *aspf_unwrap_atomic(uint64_t addr) {
    if (addr == 0 || (addr & 7u) != 0) {
        return nil;
    }
    return (__bridge AspfAtomicBox *)(const void *)(uintptr_t)addr;
}

uint64_t aspf_mtl_atomic_new(uint64_t initial) {
    @autoreleasepool {
        AspfAtomicBox *box = [AspfAtomicBox new];
        if (box == nil) {
            return 0;
        }
        atomic_init(&box->value, initial);
        return (uint64_t)(uintptr_t)CFBridgingRetain(box);
    }
}

void aspf_mtl_atomic_free(uint64_t addr) {
    if (addr == 0 || (addr & 7u) != 0) {
        return;
    }
    id released = CFBridgingRelease((const void *)(uintptr_t)addr);
    (void)released;
}

uint64_t aspf_mtl_atomic_load(uint64_t addr) {
    __unsafe_unretained AspfAtomicBox *box = aspf_unwrap_atomic(addr);
    if (box == nil) {
        return 0;
    }
    return atomic_load_explicit(&box->value, memory_order_acquire);
}

void aspf_mtl_atomic_store(uint64_t addr, uint64_t val) {
    __unsafe_unretained AspfAtomicBox *box = aspf_unwrap_atomic(addr);
    if (box == nil) {
        return;
    }
    atomic_store_explicit(&box->value, val, memory_order_release);
}

uint64_t aspf_mtl_atomic_fetch_add(uint64_t addr, uint64_t delta) {
    __unsafe_unretained AspfAtomicBox *box = aspf_unwrap_atomic(addr);
    if (box == nil) {
        return 0;
    }
    return atomic_fetch_add_explicit(&box->value, delta, memory_order_acq_rel);
}

uint64_t aspf_mtl_atomic_fetch_sub(uint64_t addr, uint64_t delta) {
    __unsafe_unretained AspfAtomicBox *box = aspf_unwrap_atomic(addr);
    if (box == nil) {
        return 0;
    }
    return atomic_fetch_sub_explicit(&box->value, delta, memory_order_seq_cst);
}

uint64_t aspf_mtl_atomic_fetch_max(uint64_t addr, uint64_t val) {
    __unsafe_unretained AspfAtomicBox *box = aspf_unwrap_atomic(addr);
    if (box == nil) {
        return 0;
    }
    uint64_t prev = atomic_load_explicit(&box->value, memory_order_acquire);
    while (prev < val &&
           !atomic_compare_exchange_weak_explicit(
               &box->value, &prev, val, memory_order_seq_cst, memory_order_acquire)) {
    }
    return prev;
}

int32_t aspf_mtl_atomic_cas(uint64_t addr, uint64_t expected, uint64_t desired) {
    __unsafe_unretained AspfAtomicBox *box = aspf_unwrap_atomic(addr);
    if (box == nil) {
        return 0;
    }
    uint64_t exp = expected;
    return atomic_compare_exchange_strong_explicit(
        &box->value, &exp, desired, memory_order_seq_cst, memory_order_acquire) ? 1 : 0;
}

// ---------------------------------------------------------------------------
// Darwin host telemetry & OS version
// ---------------------------------------------------------------------------
int32_t aspf_darwin_vm_snapshot(aspf_darwin_vm_t *out) {
    if (out == NULL) {
        return -1;
    }
    memset(out, 0, sizeof(*out));
    task_vm_info_data_t info;
    memset(&info, 0, sizeof(info));
    mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
    kern_return_t kr = task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count);
    if (kr != KERN_SUCCESS) {
        return (int32_t)kr;
    }
    out->phys_footprint = (uint64_t)info.phys_footprint;
    out->internal = (uint64_t)info.internal;
    out->compressed = (uint64_t)info.compressed;
    out->resident = (uint64_t)info.resident_size;
    out->virtual_size = (uint64_t)info.virtual_size;
    out->device = (uint64_t)info.device;
    return 0;
}

uint64_t aspf_darwin_available_headroom(void) {
#if !TARGET_OS_OSX && TARGET_OS_IPHONE
    return (uint64_t)os_proc_available_memory();
#else
    return 0;
#endif
}

void aspf_darwin_release_malloc_pressure(void) {
    (void)malloc_zone_pressure_relief(NULL, 0);
}

static _Atomic uint64_t                g_darwin_mem_warn_count = 0ULL;
static _Atomic uint64_t                g_darwin_mem_warn_last_soft_ns = 0ULL;
static pthread_mutex_t                 g_darwin_mem_warn_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_darwin_memory_warning_cb_t g_darwin_mem_warn_cb = NULL;
static uint64_t                        g_darwin_mem_warn_ctx = 0ULL;

uint64_t aspf_darwin_memory_warning(void) {
    uint64_t count = atomic_fetch_add_explicit(&g_darwin_mem_warn_count, 1ULL, memory_order_acq_rel) + 1ULL;
    uint64_t avail = aspf_darwin_available_headroom();
    int should_relieve = 1;
    if (avail >= (1024ULL << 20)) {
        uint64_t now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        uint64_t prev = atomic_load_explicit(&g_darwin_mem_warn_last_soft_ns, memory_order_relaxed);
        if (prev != 0ULL && now >= prev && (now - prev) < 2000000000ULL) {
            should_relieve = 0;
        } else {
            uint64_t next = (now != 0ULL) ? now : 1ULL;
            if (!atomic_compare_exchange_strong_explicit(
                    &g_darwin_mem_warn_last_soft_ns, &prev, next,
                    memory_order_acq_rel, memory_order_relaxed)) {
                should_relieve = 0;
            }
        }
    }
    if (should_relieve) {
        (void)malloc_zone_pressure_relief(NULL, 0);
    }
    pthread_mutex_lock(&g_darwin_mem_warn_mu);
    aspf_darwin_memory_warning_cb_t cb = g_darwin_mem_warn_cb;
    uint64_t ctx = g_darwin_mem_warn_ctx;
    pthread_mutex_unlock(&g_darwin_mem_warn_mu);
    if (cb != NULL) {
        cb(count, avail, ctx);
    }
    return count;
}

uint64_t aspf_darwin_memory_warning_count(void) {
    return atomic_load_explicit(&g_darwin_mem_warn_count, memory_order_acquire);
}

void aspf_darwin_set_memory_warning_callback(aspf_darwin_memory_warning_cb_t cb, uint64_t ctx) {
    pthread_mutex_lock(&g_darwin_mem_warn_mu);
    g_darwin_mem_warn_cb = cb;
    g_darwin_mem_warn_ctx = ctx;
    pthread_mutex_unlock(&g_darwin_mem_warn_mu);
}

int32_t aspf_darwin_thermal_state(void) {
    @autoreleasepool {
        NSProcessInfo *info = [NSProcessInfo processInfo];
        if (info == nil) {
            return -1;
        }
        return (int32_t)[info thermalState];
    }
}

uint64_t aspf_darwin_physical_memory(void) {
    uint64_t v = 0;
    size_t len = sizeof(v);
    if (sysctlbyname("hw.memsize", &v, &len, NULL, 0) != 0) {
        return 0;
    }
    return v;
}

uint32_t aspf_darwin_gpu_core_count(uint64_t registry_id) {
#if TARGET_OS_OSX
    CFMutableDictionaryRef matching = IOServiceMatching("AGXAccelerator");
    if (matching == NULL) {
        return 0;
    }
    io_iterator_t iter = 0;
    // IOServiceGetMatchingServices consumes `matching` on both success and failure.
    if (IOServiceGetMatchingServices(kIOMainPortDefault, matching, &iter) != KERN_SUCCESS || iter == 0) {
        return 0;
    }
    CFStringRef key = CFSTR("gpu-core-count");
    uint32_t fallback = 0;
    uint32_t matched = 0;
    io_registry_entry_t entry = 0;
    while ((entry = IOIteratorNext(iter)) != 0) {
        CFTypeRef prop = IORegistryEntryCreateCFProperty(entry, key, kCFAllocatorDefault, 0);
        if (prop != NULL) {
            int32_t val = 0;
            if (CFGetTypeID(prop) == CFNumberGetTypeID() &&
                CFNumberGetValue((CFNumberRef)prop, kCFNumberSInt32Type, &val) &&
                val > 0) {
                uint32_t cores = (uint32_t)val;
                if (fallback == 0) {
                    fallback = cores;
                }
                uint64_t eid = 0;
                if (registry_id != 0 &&
                    IORegistryEntryGetRegistryEntryID(entry, &eid) == KERN_SUCCESS &&
                    eid == registry_id) {
                    matched = cores;
                    CFRelease(prop);
                    IOObjectRelease(entry);
                    break;
                }
            }
            CFRelease(prop);
        }
        IOObjectRelease(entry);
    }
    IOObjectRelease(iter);
    return matched != 0 ? matched : fallback;
#else
    (void)registry_id;
    return 0;
#endif
}

void aspf_darwin_os_version(aspf_mtl_size3_t *out) {
    if (out == NULL) {
        return;
    }
    @autoreleasepool {
        NSOperatingSystemVersion v = [[NSProcessInfo processInfo] operatingSystemVersion];
        out->x = v.majorVersion > 0 ? (uint32_t)v.majorVersion : 0;
        out->y = v.minorVersion > 0 ? (uint32_t)v.minorVersion : 0;
        out->z = v.patchVersion > 0 ? (uint32_t)v.patchVersion : 0;
    }
}

uint32_t aspf_darwin_os_version_string(char *buf, uint32_t cap) {
    if (buf != NULL && cap > 0) {
        buf[0] = '\0';
    }
    @autoreleasepool {
        NSString *s = [[NSProcessInfo processInfo] operatingSystemVersionString];
        const char *utf8 = s != nil ? [s UTF8String] : NULL;
        if (utf8 == NULL) {
            return 0;
        }
        size_t len = strlen(utf8);
        (void)aspf_copy_utf8_trunc(buf, cap, utf8, len);
        return len > UINT32_MAX ? UINT32_MAX : (uint32_t)len;
    }
}

// ---------------------------------------------------------------------------
// MTLDevice & MTLAllocation
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_create_default_device(void) {
    @autoreleasepool {
        return aspf_wrap(MTLCreateSystemDefaultDevice());
    }
}

uint32_t aspf_mtl_device_name(aspf_mtl_t dev_h, char *buf, uint32_t cap) {
    if (buf != NULL && cap > 0) {
        buf[0] = '\0';
    }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    @autoreleasepool {
        NSString *name = [dev name];
        const char *utf8 = name != nil ? [name UTF8String] : NULL;
        if (utf8 == NULL) {
            return 0;
        }
        size_t len = strlen(utf8);
        (void)aspf_copy_utf8_trunc(buf, cap, utf8, len);
        return len > UINT32_MAX ? UINT32_MAX : (uint32_t)len;
    }
}

uint64_t aspf_mtl_device_registry_id(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return dev != nil ? [dev registryID] : 0;
}

int32_t aspf_mtl_device_has_unified_memory(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return (dev != nil && [dev hasUnifiedMemory]) ? 1 : 0;
}

uint64_t aspf_mtl_device_recommended_working_set(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return dev != nil ? [dev recommendedMaxWorkingSetSize] : 0;
}

uint64_t aspf_mtl_device_max_buffer_length(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return dev != nil ? (uint64_t)[dev maxBufferLength] : 0;
}

uint64_t aspf_mtl_device_max_threadgroup_memory_length(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return dev != nil ? (uint64_t)[dev maxThreadgroupMemoryLength] : 0;
}

void aspf_mtl_device_max_threads_per_threadgroup(aspf_mtl_t dev_h, aspf_mtl_size3_t *out) {
    if (out == NULL) {
        return;
    }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        out->x = 0;
        out->y = 0;
        out->z = 0;
        return;
    }
    MTLSize s = [dev maxThreadsPerThreadgroup];
    out->x = (uint32_t)s.width;
    out->y = (uint32_t)s.height;
    out->z = (uint32_t)s.depth;
}

int32_t aspf_mtl_device_supports_family(aspf_mtl_t dev_h, uint32_t family) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    return [dev supportsFamily:(MTLGPUFamily)(NSInteger)family] ? 1 : 0;
}

int32_t aspf_mtl_device_supports_metal4(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        return [dev supportsFamily:MTLGPUFamilyMetal4] ? 1 : 0;
    ASPF_MTL_AVAIL_POP }
    return 0;
}

int32_t aspf_mtl_device_supports_sample_count(aspf_mtl_t dev_h, uint32_t samples) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || samples == 0) {
        return 0;
    }
    return [dev supportsTextureSampleCount:(NSUInteger)samples] ? 1 : 0;
}

int32_t aspf_mtl_device_supports_raster_order_groups(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return (dev != nil && [dev areRasterOrderGroupsSupported]) ? 1 : 0;
}

int32_t aspf_mtl_device_supports_prog_sample_pos(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return (dev != nil && [dev areProgrammableSamplePositionsSupported]) ? 1 : 0;
}

static const uint8_t kAspfShaderValKey = 0;

int32_t aspf_mtl_device_is_shader_validation_active(aspf_mtl_t dev_h) {
    static dispatch_once_t env_once;
    static int32_t env_active = 0;
    dispatch_once(&env_once, ^{
        const char *env = getenv("MTL_SHADER_VALIDATION");
        env_active = (env != NULL && strcmp(env, "1") == 0) ? 1 : 0;
    });
    if (env_active != 0) {
        return 1;
    }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    @autoreleasepool {
        NSNumber *cached = (NSNumber *)objc_getAssociatedObject(dev, &kAspfShaderValKey);
        if (cached != nil) {
            return [cached boolValue] ? 1 : 0;
        }
        BOOL active = aspf_has_gpu_debug_wrapper(dev);
        if (!active) {
            if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
                if ([dev respondsToSelector:@selector(newCommandBuffer)]) {
                    id<MTL4CommandBuffer> cb = [dev newCommandBuffer];
                    if (cb != nil && aspf_has_gpu_debug_wrapper(cb)) {
                        active = YES;
                    }
                }
            ASPF_MTL_AVAIL_POP }
        }
        objc_setAssociatedObject(dev, &kAspfShaderValKey, active ? @YES : @NO, OBJC_ASSOCIATION_RETAIN);
        return active ? 1 : 0;
    }
}

uint64_t aspf_mtl_allocation_size(aspf_mtl_t alloc_h) {
    id obj = aspf_unwrap(alloc_h);
    if (obj == nil || !ASPF_RESPONDS(obj, allocatedSize)) {
        return 0;
    }
    if (@available(macOS 15.0, iOS 18.0, *)) {
        return (uint64_t)[(id<MTLAllocation>)obj allocatedSize];
    }
    return 0;
}

// ---------------------------------------------------------------------------
// MTLResidencySet
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_residency_new(aspf_mtl_t dev_h, uint32_t initial_cap, const char *label, char *err, uint32_t err_cap) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice");
        return 0;
    }
    if (@available(macOS 15.0, iOS 18.0, *)) {
        @autoreleasepool {
            MTLResidencySetDescriptor *desc = nil;
            NSString *ns_label = nil;
            NSError *ns_err = nil;
            id<MTLResidencySet> set = nil;
            aspf_mtl_t out_h = 0;
            @try {
                desc = [MTLResidencySetDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTLResidencySetDescriptor allocation failed");
                } else {
                    desc.initialCapacity = (NSUInteger)initial_cap;
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        desc.label = ns_label;
                    }
                    set = [dev newResidencySetWithDescriptor:desc error:&ns_err];
                    if (set == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newResidencySetWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newResidencySetWithDescriptor");
                set = nil;
            }
            if (set != nil) {
                out_h = aspf_wrap(set);
            }
            return out_h;
        }
    }
    aspf_write_err_cstr(err, err_cap, "MTLResidencySet requires macOS 15.0 / iOS 18.0 or later");
    return 0;
}

void aspf_mtl_residency_add(aspf_mtl_t set_h, aspf_mtl_t alloc_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    id<MTLAllocation> alloc = (id<MTLAllocation>)aspf_unwrap(alloc_h);
    if (set == nil || alloc == nil) {
        return;
    }
    [set addAllocation:alloc];
}

void aspf_mtl_residency_remove(aspf_mtl_t set_h, aspf_mtl_t alloc_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    id<MTLAllocation> alloc = (id<MTLAllocation>)aspf_unwrap(alloc_h);
    if (set == nil || alloc == nil) {
        return;
    }
    [set removeAllocation:alloc];
}

API_AVAILABLE(macos(15.0), ios(18.0))
static void aspf_residency_mutate_batch(id<MTLResidencySet> set, const aspf_mtl_t *allocs, uint32_t count, BOOL is_add) {
    __unsafe_unretained id<MTLAllocation> stack[64];
    uint32_t i = 0;
    while (i < count) {
        uint32_t n = 0;
        while (i < count && n < 64) {
            id obj = aspf_unwrap(allocs[i++]);
            if (obj != nil) {
                stack[n++] = (id<MTLAllocation>)obj;
            }
        }
        if (n == 1) {
            if (is_add) {
                [set addAllocation:stack[0]];
            } else {
                [set removeAllocation:stack[0]];
            }
        } else if (n > 1) {
            if (is_add) {
                [set addAllocations:stack count:(NSUInteger)n];
            } else {
                [set removeAllocations:stack count:(NSUInteger)n];
            }
        }
    }
}

void aspf_mtl_residency_add_batch(aspf_mtl_t set_h, const aspf_mtl_t *allocs, uint32_t count) {
    if (@available(macOS 15.0, iOS 18.0, *)) {
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (set == nil || allocs == NULL || count == 0) {
            return;
        }
        aspf_residency_mutate_batch(set, allocs, count, YES);
    }
}

void aspf_mtl_residency_remove_batch(aspf_mtl_t set_h, const aspf_mtl_t *allocs, uint32_t count) {
    if (@available(macOS 15.0, iOS 18.0, *)) {
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (set == nil || allocs == NULL || count == 0) {
            return;
        }
        aspf_residency_mutate_batch(set, allocs, count, NO);
    }
}

void aspf_mtl_residency_commit(aspf_mtl_t set_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    if (set != nil) {
        [set commit];
    }
}

void aspf_mtl_residency_request(aspf_mtl_t set_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    if (set != nil) {
        [set requestResidency];
    }
}

void aspf_mtl_residency_end(aspf_mtl_t set_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    if (set != nil) {
        [set endResidency];
    }
}

int32_t aspf_mtl_residency_contains(aspf_mtl_t set_h, aspf_mtl_t alloc_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    id<MTLAllocation> alloc = (id<MTLAllocation>)aspf_unwrap(alloc_h);
    if (set == nil || alloc == nil) {
        return 0;
    }
    return [set containsAllocation:alloc] ? 1 : 0;
}

uint64_t aspf_mtl_residency_count(aspf_mtl_t set_h) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    return set != nil ? (uint64_t)[set allocationCount] : 0;
}

// ---------------------------------------------------------------------------
// MTL4CommandQueue / MTL4CommandAllocator / MTL4CommandBuffer
// ---------------------------------------------------------------------------
static const uint8_t kAspfOwningDeviceKey = 0;
static const uint8_t kAspfQueueAsyncKey = 0;
static const uint8_t kAspfDrawableQueueKey = 0;

#define ASPF_QUEUE_MAX_COALESCE 4u
#define ASPF_QUEUE_MAX_DEFERRED_SIGS 8u
#define ASPF_DEF_SIG_REG_CAP 32u

typedef struct {
    const void *ev_ret;
    uint64_t val;
} AspfDefSig;

typedef struct {
    AspfDefSig items[ASPF_QUEUE_MAX_DEFERRED_SIGS];
    uint32_t count;
} AspfDefSigBatch;

typedef struct {
    uintptr_t ev_key;
    const void *q_ret;
} AspfDefSigReg;

static _Atomic uint32_t g_deferred_sig_total = 0u;
static pthread_mutex_t g_deferred_sig_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfDefSigReg g_deferred_sig_reg[ASPF_DEF_SIG_REG_CAP];

static inline void aspf_def_sig_batch_release(AspfDefSigBatch *b) {
    for (uint32_t i = 0u; i < b->count; ++i) {
        if (b->items[i].ev_ret != NULL) {
            id tmp = (__bridge_transfer id)b->items[i].ev_ret;
            (void)tmp;
            b->items[i].ev_ret = NULL;
        }
    }
    b->count = 0u;
}

static inline BOOL aspf_def_sig_reg_add(id ev, id q) {
    uintptr_t key = (uintptr_t)(__bridge void *)ev;
    const void *q_ptr = (__bridge const void *)q;
    pthread_mutex_lock(&g_deferred_sig_mu);
    uint32_t free_idx = ASPF_DEF_SIG_REG_CAP;
    for (uint32_t i = 0u; i < ASPF_DEF_SIG_REG_CAP; ++i) {
        if (g_deferred_sig_reg[i].ev_key == key && g_deferred_sig_reg[i].q_ret == q_ptr) {
            pthread_mutex_unlock(&g_deferred_sig_mu);
            return YES;
        }
        if (free_idx == ASPF_DEF_SIG_REG_CAP && g_deferred_sig_reg[i].ev_key == 0u) {
            free_idx = i;
        }
    }
    if (free_idx == ASPF_DEF_SIG_REG_CAP) {
        pthread_mutex_unlock(&g_deferred_sig_mu);
        return NO;
    }
    g_deferred_sig_reg[free_idx].ev_key = key;
    g_deferred_sig_reg[free_idx].q_ret = (__bridge_retained const void *)q;
    atomic_fetch_add_explicit(&g_deferred_sig_total, 1u, memory_order_release);
    pthread_mutex_unlock(&g_deferred_sig_mu);
    return YES;
}

static inline uint32_t aspf_def_sig_reg_remove_batch(
    id q, const AspfDefSigBatch *b, const void *out_q_rels[ASPF_QUEUE_MAX_DEFERRED_SIGS]
) {
    uint32_t rn = 0u;
    if (b->count == 0u) {
        return 0u;
    }
    const void *q_ptr = (__bridge const void *)q;
    pthread_mutex_lock(&g_deferred_sig_mu);
    for (uint32_t k = 0u; k < b->count; ++k) {
        uintptr_t key = (uintptr_t)b->items[k].ev_ret;
        for (uint32_t i = 0u; i < ASPF_DEF_SIG_REG_CAP; ++i) {
            if (g_deferred_sig_reg[i].ev_key == key && g_deferred_sig_reg[i].q_ret == q_ptr) {
                g_deferred_sig_reg[i].ev_key = 0u;
                out_q_rels[rn++] = g_deferred_sig_reg[i].q_ret;
                g_deferred_sig_reg[i].q_ret = NULL;
                atomic_fetch_sub_explicit(&g_deferred_sig_total, 1u, memory_order_acq_rel);
                break;
            }
        }
    }
    pthread_mutex_unlock(&g_deferred_sig_mu);
    return rn;
}

static inline void aspf_release_q_refs(const void *rels[], uint32_t n) {
    for (uint32_t i = 0u; i < n; ++i) {
        if (rels[i] != NULL) {
            id tmp = (__bridge_transfer id)rels[i];
            (void)tmp;
        }
    }
}

static BOOL aspf_queue_flush_pending(id q);

static inline void aspf_flush_deferred_signal_for_event_impl(__unsafe_unretained id ev, const void *skip_q_ptr) {
    if (__builtin_expect(ev == nil || atomic_load_explicit(&g_deferred_sig_total, memory_order_acquire) == 0u, 1)) {
        return;
    }
    uintptr_t key = (uintptr_t)(__bridge void *)ev;
    for (uint32_t attempt = 0u; attempt < ASPF_DEF_SIG_REG_CAP; ++attempt) {
        id q_to_flush = nil;
        pthread_mutex_lock(&g_deferred_sig_mu);
        for (uint32_t i = 0u; i < ASPF_DEF_SIG_REG_CAP; ++i) {
            if (g_deferred_sig_reg[i].ev_key == key && g_deferred_sig_reg[i].q_ret != skip_q_ptr) {
                q_to_flush = (__bridge id)g_deferred_sig_reg[i].q_ret;
                break;
            }
        }
        pthread_mutex_unlock(&g_deferred_sig_mu);
        if (q_to_flush == nil) {
            return;
        }
        (void)aspf_queue_flush_pending(q_to_flush);
    }
}

static inline void aspf_flush_deferred_signal_for_event(__unsafe_unretained id ev) {
    aspf_flush_deferred_signal_for_event_impl(ev, NULL);
}

@interface AspfQueueAsyncState : NSObject {
@public
    dispatch_queue_t dq;
    _Atomic uint64_t pending;
    pthread_mutex_t batch_mu;
    id batch_cbs[ASPF_QUEUE_MAX_COALESCE];
    uint32_t batch_count;
    BOOL batch_has_ml;
    id batch_sig_ev;
    uint64_t batch_sig_val;
    id def_sig_ev[ASPF_QUEUE_MAX_DEFERRED_SIGS];
    uint64_t def_sig_val[ASPF_QUEUE_MAX_DEFERRED_SIGS];
    uint32_t def_sig_count;
}
@end

@implementation AspfQueueAsyncState
- (instancetype)init {
    self = [super init];
    if (self != nil) {
        pthread_mutex_init(&batch_mu, NULL);
        atomic_init(&pending, 0u);
    }
    return self;
}
- (void)dealloc {
    pthread_mutex_destroy(&batch_mu);
}
@end

static _Atomic uint64_t g_stat_cb_batches = 0u;
static _Atomic uint64_t g_stat_cb_total = 0u;
static _Atomic uint64_t g_stat_cb_coalesced = 0u;
static _Atomic uint64_t g_stat_cb_ml_async = 0u;
static _Atomic uint64_t g_stat_cb_fifo_async = 0u;
static _Atomic uint64_t g_stat_cb_inline = 0u;
static _Atomic uint64_t g_stat_mb_ok = 0u;
static _Atomic uint64_t g_stat_mb_drop = 0u;
static _Atomic uint64_t g_stat_mb_replaced = 0u;
static _Atomic uint64_t g_stat_mb_nil_dr = 0u;
static _Atomic uint64_t g_stat_mb_fmt_skip = 0u;
static _Atomic uint64_t g_stat_mb_blit_copy = 0u;
static _Atomic uint64_t g_stat_mb_blit_rp = 0u;

static inline BOOL aspf_env_bool_default(int *cache, const char *name, const char *alt, BOOL def_val) {
    int v = __atomic_load_n(cache, __ATOMIC_RELAXED);
    if (__builtin_expect(v < 0, 0)) {
        const char *env = getenv(name);
        if ((env == NULL || env[0] == '\0') && alt != NULL) {
            env = getenv(alt);
        }
        if (env == NULL || env[0] == '\0') {
            v = def_val ? 1 : 0;
        } else {
            v = (env[0] == '0' && env[1] == '\0') ? 0 : 1;
        }
        __atomic_store_n(cache, v, __ATOMIC_RELAXED);
    }
    return v != 0;
}

// Default OFF (matches legacy-rust `queue.rs`): offloading ordinary commits onto a
// separate thread regresses Cauldron Lake p95 by +1.1-1.6 ms. Set PORT_ASYNC_COMMIT=1
// to offload every commit.
static inline BOOL aspf_async_commit_all_enabled(void) {
    static int cached = -1;
    return aspf_env_bool_default(&cached, "PORT_ASYNC_COMMIT", NULL, NO);
}

// Default ON: offload only commits containing MetalFX/ML work (preCommit submits ANE
// synchronously) while keeping ordinary render/compute commits inline when idle.
static inline BOOL aspf_async_ml_commit_enabled(void) {
    static int cached = -1;
    return aspf_env_bool_default(&cached, "PORT_ASYNC_ML_COMMIT", NULL, YES);
}

// Default OFF: coalesce up to 4 non-ML CBs and their progress-event signals between
// fence signals/waits, residency removals, and presents.
static inline BOOL aspf_cb_coalesce_enabled(void) {
    static int cached = -1;
    return aspf_env_bool_default(&cached, "PORT_CB_COALESCE", NULL, NO);
}

static inline BOOL aspf_fence_signal_coalesce_enabled(void) {
    static int cached = -1;
    return aspf_env_bool_default(&cached, "PORT_FENCE_SIGNAL_COALESCE", NULL, NO);
}

int32_t aspf_mtl4_present_mb_enabled(void) {
    static int cached = -1;
    return aspf_env_bool_default(&cached, "PORT_PRESENT_MAILBOX", NULL, YES) ? 1 : 0;
}

int32_t aspf_mtl_enc_stats_enabled(void) {
    static int cached = -1;
    return aspf_env_bool_default(&cached, "PORT_ENC_STATS", "AW2_ENC_STATS", NO) ? 1 : 0;
}

static _Atomic uint64_t g_uav_brk_seen[16];
static _Atomic uint64_t g_uav_brk_counts[16];

void aspf_mtl_enc_stats_note_uav_break(
    uint32_t is_trans, uint32_t before, uint32_t after, uint32_t is_buf, uint32_t ruav_bits
) {
    if (!aspf_mtl_enc_stats_enabled()) {
        return;
    }
    uint64_t tag = ((uint64_t)(is_trans & 1u) << 63u)
        | ((uint64_t)(ruav_bits & 7u) << 59u)
        | (1ULL << 58u)
        | ((uint64_t)(is_buf & 3u) << 56u)
        | ((uint64_t)(before & 0xFFFFFFu) << 24u)
        | (uint64_t)(after & 0xFFFFFFu);
    for (uint32_t i = 0u; i < 16u; ++i) {
        uint64_t cur = atomic_load_explicit(&g_uav_brk_seen[i], memory_order_relaxed);
        if (cur == tag) {
            atomic_fetch_add_explicit(&g_uav_brk_counts[i], 1ULL, memory_order_relaxed);
            return;
        }
        if (cur == 0u) {
            uint64_t exp = 0u;
            if (atomic_compare_exchange_strong_explicit(
                    &g_uav_brk_seen[i], &exp, tag, memory_order_relaxed, memory_order_relaxed)) {
                atomic_fetch_add_explicit(&g_uav_brk_counts[i], 1ULL, memory_order_relaxed);
                return;
            }
            if (exp == tag) {
                atomic_fetch_add_explicit(&g_uav_brk_counts[i], 1ULL, memory_order_relaxed);
                return;
            }
        }
    }
}

void aspf_mtl_enc_stats_print(const uint64_t *vals, uint32_t count) {
    if (!aspf_mtl_enc_stats_enabled()) {
        return;
    }
    uint64_t v[48];
    memset(v, 0, sizeof(v));
    uint32_t n = count < 48u ? count : 48u;
    if (vals != NULL && n > 0u) {
        memcpy(v, vals, (size_t)n * sizeof(uint64_t));
    }
    fprintf(
        stderr,
        "[enc-stats] cls=%llu rp_draw=%llu cs_enc=%llu barriers=%llu rtv_cs=%llu rtv_rp=%llu dsv_rp=%llu uav_clr=%llu "
        "brk_bar=%llu(att=%llu alias=%llu uav=%llu com=%llu oth=%llu) brk_tgt=%llu brk_cs=%llu brk_clr=%llu brk_ts=%llu brk_occ=%llu brk_oth=%llu om_reuse=%llu "
        "cb_split=%llu r2r_el=%llu r2r_unm=%llu bar_ecs=%llu bar_qcs=%llu bar_qgf=%llu bar_ast=%llu "
        "mb_enq=%llu mb_drop=%llu mb_sync=%llu | "
        "cb_batches=%llu cb_tot=%llu cb_coal=%llu cb_ml=%llu cb_fifo=%llu cb_inl=%llu "
        "mb_ok=%llu mb_rep=%llu mb_nildr=%llu mb_fskip=%llu mb_copy=%llu mb_rp=%llu mb_cdrop=%llu | "
        "ecs(d=%llu f=%llu[%llu,%llu,%llu] b=%llu byp=%llu,%llu) disp(ex=%llu inv=%llu punb=%llu va=%llu tex=%llu skip=%llu) rclr(bar=%llu cls=%llu imm=%llu)\n",
        (unsigned long long)v[0], (unsigned long long)v[1], (unsigned long long)v[2], (unsigned long long)v[3],
        (unsigned long long)v[4], (unsigned long long)v[5], (unsigned long long)v[6], (unsigned long long)v[7],
        (unsigned long long)v[8], (unsigned long long)v[19], (unsigned long long)v[20], (unsigned long long)v[21],
        (unsigned long long)v[22], (unsigned long long)v[23], (unsigned long long)v[9], (unsigned long long)v[10],
        (unsigned long long)v[11], (unsigned long long)v[12], (unsigned long long)v[13], (unsigned long long)v[14],
        (unsigned long long)v[15], (unsigned long long)v[24], (unsigned long long)v[25], (unsigned long long)v[26],
        (unsigned long long)v[27], (unsigned long long)v[28], (unsigned long long)v[29], (unsigned long long)v[30],
        (unsigned long long)v[16], (unsigned long long)v[17], (unsigned long long)v[18],
        (unsigned long long)atomic_load_explicit(&g_stat_cb_batches, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_cb_total, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_cb_coalesced, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_cb_ml_async, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_cb_fifo_async, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_cb_inline, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_ok, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_replaced, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_nil_dr, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_fmt_skip, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_blit_copy, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_blit_rp, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&g_stat_mb_drop, memory_order_relaxed),
        (unsigned long long)v[31], (unsigned long long)v[32], (unsigned long long)v[40], (unsigned long long)v[41], (unsigned long long)v[42],
        (unsigned long long)v[33], (unsigned long long)v[43], (unsigned long long)v[44],
        (unsigned long long)v[34], (unsigned long long)v[35], (unsigned long long)v[36],
        (unsigned long long)v[37], (unsigned long long)v[38], (unsigned long long)v[39],
        (unsigned long long)v[45], (unsigned long long)v[46], (unsigned long long)v[47]
    );
    if (v[21] > 0u) {
        fprintf(stderr, "[enc-uav-brk]");
        for (uint32_t i = 0u; i < 16u; ++i) {
            uint64_t tag = atomic_load_explicit(&g_uav_brk_seen[i], memory_order_relaxed);
            if (tag == 0u) {
                break;
            }
            uint64_t cnt = atomic_load_explicit(&g_uav_brk_counts[i], memory_order_relaxed);
            uint32_t is_tr = (uint32_t)((tag >> 63u) & 1u);
            uint32_t is_buf = (uint32_t)((tag >> 56u) & 3u);
            uint32_t ruav = (uint32_t)((tag >> 59u) & 7u);
            uint32_t bef = (uint32_t)((tag >> 24u) & 0xFFFFFFu);
            uint32_t aft = (uint32_t)(tag & 0xFFFFFFu);
            fprintf(
                stderr,
                " %s(0x%x->0x%x,b=%u,r=%u)=%llu",
                is_tr ? "tr" : "uav", bef, aft, is_buf, ruav, (unsigned long long)cnt
            );
        }
        fputc('\n', stderr);
    }
    fflush(stderr);
}

static inline void aspf_queue_attach_async(id q) {
    if (q == nil) {
        return;
    }
    BOOL want_dq = aspf_async_commit_all_enabled() || aspf_async_ml_commit_enabled();
    BOOL want_coal = aspf_cb_coalesce_enabled();
    if (!want_dq && !want_coal) {
        return;
    }
    AspfQueueAsyncState *st = [AspfQueueAsyncState new];
    if (st == nil) {
        return;
    }
    if (want_dq) {
        dispatch_queue_attr_t attr = dispatch_queue_attr_make_with_qos_class(
            DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0);
        st->dq = dispatch_queue_create("d3d12-metal-commit", attr);
    }
    objc_setAssociatedObject(q, &kAspfQueueAsyncKey, st, OBJC_ASSOCIATION_RETAIN);
}

static inline AspfQueueAsyncState *aspf_queue_async_state(id q) {
    if (q == nil) {
        return nil;
    }
    return (AspfQueueAsyncState *)objc_getAssociatedObject(q, &kAspfQueueAsyncKey);
}

static inline AspfQueueAsyncState *aspf_queue_pending_state(id q) {
    AspfQueueAsyncState *st = aspf_queue_async_state(q);
    if (st != nil && st->dq != nil && atomic_load_explicit(&st->pending, memory_order_acquire) != 0u) {
        return st;
    }
    return nil;
}

static inline uint32_t aspf_take_def_sigs_locked(
    id q, AspfQueueAsyncState *st, AspfDefSigBatch *out,
    const void *out_q_rels[ASPF_QUEUE_MAX_DEFERRED_SIGS]
) {
    uint32_t dn = st->def_sig_count;
    out->count = dn;
    if (dn == 0u) {
        return 0u;
    }
    for (uint32_t i = 0u; i < dn; ++i) {
        out->items[i].ev_ret = (__bridge_retained const void *)st->def_sig_ev[i];
        out->items[i].val = st->def_sig_val[i];
        st->def_sig_ev[i] = nil;
        st->def_sig_val[i] = 0u;
    }
    st->def_sig_count = 0u;
    return aspf_def_sig_reg_remove_batch(q, out, out_q_rels);
}

static BOOL aspf_queue_submit_small(
    id q_obj, AspfQueueAsyncState *st,
    id c0, id c1, id c2, id c3, uint32_t count,
    id sig_ev_obj, uint64_t sig_val, BOOL prefer_async,
    AspfDefSigBatch extra_sigs
) {
    if (q_obj == nil || count == 0u || !aspf_has_mtl26()) {
        aspf_def_sig_batch_release(&extra_sigs);
        return count == 0u;
    }
    ASPF_MTL_AVAIL_PUSH
    id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)q_obj;
    id<MTLEvent> sig_ev = (id<MTLEvent>)sig_ev_obj;
    BOOL has_dq = (st != nil && st->dq != nil);
    BOOL want_async = prefer_async && aspf_async_ml_commit_enabled();
    BOOL all_async = aspf_async_commit_all_enabled();
    BOOL fifo_async = has_dq && atomic_load_explicit(&st->pending, memory_order_acquire) != 0u;
    if (aspf_mtl_enc_stats_enabled()) {
        atomic_fetch_add_explicit(&g_stat_cb_batches, 1u, memory_order_relaxed);
        atomic_fetch_add_explicit(&g_stat_cb_total, count, memory_order_relaxed);
    }
    if (has_dq && (all_async || want_async || fifo_async)) {
        if (aspf_mtl_enc_stats_enabled()) {
            if (want_async) {
                atomic_fetch_add_explicit(&g_stat_cb_ml_async, 1u, memory_order_relaxed);
            } else {
                atomic_fetch_add_explicit(&g_stat_cb_fifo_async, 1u, memory_order_relaxed);
            }
        }
        atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
        dispatch_async(st->dq, ^{
            @autoreleasepool {
                __unsafe_unretained id<MTL4CommandBuffer> arr[ASPF_QUEUE_MAX_COALESCE] = {
                    (id<MTL4CommandBuffer>)c0, (id<MTL4CommandBuffer>)c1,
                    (id<MTL4CommandBuffer>)c2, (id<MTL4CommandBuffer>)c3,
                };
                @try {
                    [q commit:arr count:(NSUInteger)count];
                    if (sig_ev != nil) {
                        [q signalEvent:sig_ev value:sig_val];
                    }
                    for (uint32_t si = 0u; si < extra_sigs.count; ++si) {
                        id<MTLEvent> sev = (__bridge id<MTLEvent>)extra_sigs.items[si].ev_ret;
                        if (sev != nil) {
                            [q signalEvent:sev value:extra_sigs.items[si].val];
                        }
                    }
                } @catch (NSException *ex) {
                    NSLog(@"MTL4CommandQueue async commit failed: %@", ex);
                } @finally {
                    for (uint32_t si = 0u; si < extra_sigs.count; ++si) {
                        if (extra_sigs.items[si].ev_ret != NULL) {
                            id tmp = (__bridge_transfer id)extra_sigs.items[si].ev_ret;
                            (void)tmp;
                        }
                    }
                }
            }
            atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
        });
        return YES;
    }
    if (aspf_mtl_enc_stats_enabled()) {
        atomic_fetch_add_explicit(&g_stat_cb_inline, 1u, memory_order_relaxed);
    }
    __unsafe_unretained id<MTL4CommandBuffer> arr[ASPF_QUEUE_MAX_COALESCE] = {
        (id<MTL4CommandBuffer>)c0, (id<MTL4CommandBuffer>)c1,
        (id<MTL4CommandBuffer>)c2, (id<MTL4CommandBuffer>)c3,
    };
    BOOL ok = NO;
    @try {
        [q commit:arr count:(NSUInteger)count];
        if (sig_ev != nil) {
            [q signalEvent:sig_ev value:sig_val];
        }
        for (uint32_t si = 0u; si < extra_sigs.count; ++si) {
            id<MTLEvent> sev = (__bridge id<MTLEvent>)extra_sigs.items[si].ev_ret;
            if (sev != nil) {
                [q signalEvent:sev value:extra_sigs.items[si].val];
            }
        }
        ok = YES;
    } @catch (NSException *ex) {
        NSLog(@"MTL4CommandQueue commit failed: %@", ex);
        ok = NO;
    } @finally {
        aspf_def_sig_batch_release(&extra_sigs);
    }
    return ok;
    ASPF_MTL_AVAIL_POP
}

static BOOL aspf_queue_flush_pending(id q) {
    AspfQueueAsyncState *st = aspf_queue_async_state(q);
    if (st == nil) {
        return YES;
    }
    pthread_mutex_lock(&st->batch_mu);
    uint32_t n = st->batch_count;
    if (n == 0u) {
        pthread_mutex_unlock(&st->batch_mu);
        return YES;
    }
    id c0 = st->batch_cbs[0]; st->batch_cbs[0] = nil;
    id c1 = n > 1u ? st->batch_cbs[1] : nil; if (n > 1u) st->batch_cbs[1] = nil;
    id c2 = n > 2u ? st->batch_cbs[2] : nil; if (n > 2u) st->batch_cbs[2] = nil;
    id c3 = n > 3u ? st->batch_cbs[3] : nil; if (n > 3u) st->batch_cbs[3] = nil;
    BOOL has_ml = st->batch_has_ml;
    id sig_ev = st->batch_sig_ev; st->batch_sig_ev = nil;
    uint64_t sig_val = st->batch_sig_val;
    st->batch_count = 0u;
    st->batch_has_ml = NO;
    st->batch_sig_val = 0u;
    AspfDefSigBatch extra_sigs;
    extra_sigs.count = 0u;
    const void *q_rels[ASPF_QUEUE_MAX_DEFERRED_SIGS];
    uint32_t q_rel_n = aspf_take_def_sigs_locked(q, st, &extra_sigs, q_rels);
    pthread_mutex_unlock(&st->batch_mu);
    aspf_release_q_refs(q_rels, q_rel_n);
    return aspf_queue_submit_small(q, st, c0, c1, c2, c3, n, sig_ev, sig_val, has_ml, extra_sigs);
}

static inline void aspf_queue_drain_async(id q) {
    (void)aspf_queue_flush_pending(q);
    AspfQueueAsyncState *st = aspf_queue_pending_state(q);
    if (st != nil) {
        dispatch_sync(st->dq, ^{});
    }
}

static inline void aspf_track_owning_device(id obj, id<MTLDevice> dev) {
    if (obj != nil && dev != nil) {
        objc_setAssociatedObject(obj, &kAspfOwningDeviceKey, dev, OBJC_ASSOCIATION_RETAIN);
    }
}

aspf_mtl_t aspf_mtl4_queue_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @autoreleasepool {
            id<MTL4CommandQueue> q = [dev newMTL4CommandQueue];
            aspf_track_owning_device(q, dev);
            aspf_queue_attach_async(q);
            return aspf_wrap(q);
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

void aspf_mtl4_queue_add_residency(aspf_mtl_t q_h, aspf_mtl_t set_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (q != nil && set != nil) {
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *st = aspf_queue_pending_state(q);
            if (st != nil) {
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [q addResidencySet:set];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
            } else {
                [q addResidencySet:set];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_queue_remove_residency(aspf_mtl_t q_h, aspf_mtl_t set_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (q != nil && set != nil) {
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *st = aspf_queue_pending_state(q);
            if (st != nil) {
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [q removeResidencySet:set];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
            } else {
                [q removeResidencySet:set];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_queue_signal_event(aspf_mtl_t q_h, aspf_mtl_t ev_h, uint64_t value) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLEvent> ev = (id<MTLEvent>)aspf_unwrap(ev_h);
        if (q != nil && ev != nil) {
            if (aspf_fence_signal_coalesce_enabled() && aspf_cb_coalesce_enabled()) {
                aspf_flush_deferred_signal_for_event_impl(ev, (__bridge const void *)q);
                AspfQueueAsyncState *cst = aspf_queue_async_state(q);
                if (cst != nil) {
                    pthread_mutex_lock(&cst->batch_mu);
                    if (cst->batch_count > 0u) {
                        BOOL updated = NO;
                        for (uint32_t i = 0u; i < cst->def_sig_count; ++i) {
                            if (cst->def_sig_ev[i] == ev) {
                                if (value > cst->def_sig_val[i]) {
                                    cst->def_sig_val[i] = value;
                                }
                                updated = YES;
                                break;
                            }
                        }
                        if (!updated && cst->def_sig_count < ASPF_QUEUE_MAX_DEFERRED_SIGS && aspf_def_sig_reg_add(ev, q)) {
                            cst->def_sig_ev[cst->def_sig_count] = ev;
                            cst->def_sig_val[cst->def_sig_count] = value;
                            cst->def_sig_count += 1u;
                            updated = YES;
                        }
                        pthread_mutex_unlock(&cst->batch_mu);
                        if (updated) {
                            return;
                        }
                    } else {
                        pthread_mutex_unlock(&cst->batch_mu);
                    }
                }
            }
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *st = aspf_queue_pending_state(q);
            if (st != nil) {
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [q signalEvent:ev value:value];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
            } else {
                [q signalEvent:ev value:value];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_queue_wait_event(aspf_mtl_t q_h, aspf_mtl_t ev_h, uint64_t value) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLEvent> ev = (id<MTLEvent>)aspf_unwrap(ev_h);
        if (q != nil && ev != nil) {
            aspf_flush_deferred_signal_for_event(ev);
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *st = aspf_queue_pending_state(q);
            if (st != nil) {
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [q waitForEvent:ev value:value];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
            } else {
                [q waitForEvent:ev value:value];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_queue_signal_drawable(aspf_mtl_t q_h, aspf_mtl_t drawable_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLDrawable> dr = (id<MTLDrawable>)aspf_unwrap(drawable_h);
        if (q != nil && dr != nil) {
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *st = aspf_queue_pending_state(q);
            if (st != nil) {
                objc_setAssociatedObject(dr, &kAspfDrawableQueueKey, st, OBJC_ASSOCIATION_RETAIN);
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [q signalDrawable:dr];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
            } else {
                [q signalDrawable:dr];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_queue_wait_drawable(aspf_mtl_t q_h, aspf_mtl_t drawable_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLDrawable> dr = (id<MTLDrawable>)aspf_unwrap(drawable_h);
        if (q != nil && dr != nil) {
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *st = aspf_queue_pending_state(q);
            if (st != nil) {
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [q waitForDrawable:dr];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
            } else {
                [q waitForDrawable:dr];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

API_AVAILABLE(macos(26.0), ios(26.0))
static BOOL aspf_mtl4_commit_impl(
    id<MTL4CommandQueue> q, const aspf_mtl_t *cbs, uint32_t count,
    MTL4CommitOptions *opts, char *err, uint32_t err_cap
) {
    __unsafe_unretained id<MTL4CommandBuffer> stack[64];
    __unsafe_unretained id<MTL4CommandBuffer> *buf = stack;
    if (count > 64) {
        buf = (__unsafe_unretained id<MTL4CommandBuffer> *)calloc((size_t)count, sizeof(id));
        if (buf == NULL) {
            aspf_write_err_cstr(err, err_cap, "command buffer array allocation failed");
            return NO;
        }
    }
    uint32_t valid = 0;
    for (uint32_t i = 0; i < count; ++i) {
        id obj = aspf_unwrap(cbs[i]);
        if (obj == nil) {
            if (buf != stack) {
                free((void *)buf);
            }
            aspf_write_err_cstr(err, err_cap, "null command buffer handle");
            return NO;
        }
        buf[valid++] = (id<MTL4CommandBuffer>)obj;
    }
    BOOL ok = NO;
    @try {
        if (opts != nil) {
            [q commit:buf count:(NSUInteger)valid options:opts];
        } else {
            [q commit:buf count:(NSUInteger)valid];
        }
        ok = YES;
    } @catch (NSException *ex) {
        aspf_write_err_ex(err, err_cap, ex, "MTL4CommandQueue commit");
        ok = NO;
    }
    if (buf != stack) {
        free((void *)buf);
    }
    return ok;
}

int32_t aspf_mtl4_queue_commit(
    aspf_mtl_t q_h, const aspf_mtl_t *cbs, uint32_t count,
    uint64_t optional_inflight_atomic_addr,
    uint64_t optional_signal_sem
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0) {
            return -1;
        }
        if ((optional_inflight_atomic_addr != 0 && (optional_inflight_atomic_addr & 7u) != 0) ||
            !aspf_handle_opt_valid(optional_signal_sem)) {
            return -1;
        }
        @autoreleasepool {
            MTL4CommitOptions *opts = nil;
            AspfAtomicBox *inflight_box = nil;
            dispatch_semaphore_t sem = nil;
            if (optional_inflight_atomic_addr != 0) {
                inflight_box = aspf_unwrap_atomic(optional_inflight_atomic_addr);
            }
            if (optional_signal_sem != 0) {
                sem = (dispatch_semaphore_t)aspf_unwrap(optional_signal_sem);
            }
            if (inflight_box != nil || sem != nil) {
                opts = [MTL4CommitOptions new];
                if (opts == nil) {
                    return -1;
                }
                [opts addFeedbackHandler:^(id<MTL4CommitFeedback> feedback) {
                    (void)feedback;
                    if (inflight_box != nil) {
                        atomic_fetch_sub_explicit(&inflight_box->value, 1, memory_order_seq_cst);
                    }
                    if (sem != nil) {
                        dispatch_semaphore_signal(sem);
                    }
                }];
            }
            (void)aspf_queue_flush_pending(q);
            AspfQueueAsyncState *raw_st = aspf_queue_async_state(q);
            AspfQueueAsyncState *st = (raw_st != nil && raw_st->dq != nil &&
                (aspf_async_commit_all_enabled() ||
                 atomic_load_explicit(&raw_st->pending, memory_order_acquire) != 0u)) ? raw_st : nil;
            if (st != nil) {
                for (uint32_t i = 0u; i < count; ++i) {
                    if (aspf_unwrap(cbs[i]) == nil) {
                        return -1;
                    }
                }
                if (count <= 4u) {
                    id<MTL4CommandBuffer> c0 = (id<MTL4CommandBuffer>)aspf_unwrap(cbs[0]);
                    id<MTL4CommandBuffer> c1 = count > 1u ? (id<MTL4CommandBuffer>)aspf_unwrap(cbs[1]) : nil;
                    id<MTL4CommandBuffer> c2 = count > 2u ? (id<MTL4CommandBuffer>)aspf_unwrap(cbs[2]) : nil;
                    id<MTL4CommandBuffer> c3 = count > 3u ? (id<MTL4CommandBuffer>)aspf_unwrap(cbs[3]) : nil;
                    atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                    dispatch_async(st->dq, ^{
                        @autoreleasepool {
                            __unsafe_unretained id<MTL4CommandBuffer> arr[4] = { c0, c1, c2, c3 };
                            @try {
                                if (opts != nil) {
                                    [q commit:arr count:(NSUInteger)count options:opts];
                                } else {
                                    [q commit:arr count:(NSUInteger)count];
                                }
                            } @catch (NSException *ex) {
                                NSLog(@"MTL4CommandQueue async commit failed: %@", ex);
                                if (inflight_box != nil) {
                                    atomic_fetch_sub_explicit(&inflight_box->value, 1, memory_order_seq_cst);
                                }
                                if (sem != nil) {
                                    dispatch_semaphore_signal(sem);
                                }
                            }
                        }
                        atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                    });
                    return 0;
                }
                const void **held = (const void **)calloc((size_t)count, sizeof(void *));
                if (held == NULL) {
                    return -1;
                }
                for (uint32_t i = 0u; i < count; ++i) {
                    held[i] = CFBridgingRetain(aspf_unwrap(cbs[i]));
                }
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        __unsafe_unretained id<MTL4CommandBuffer> *arr =
                            (__unsafe_unretained id<MTL4CommandBuffer> *)calloc((size_t)count, sizeof(id));
                        BOOL ok = NO;
                        if (arr != NULL) {
                            for (uint32_t i = 0u; i < count; ++i) {
                                arr[i] = (__bridge id<MTL4CommandBuffer>)held[i];
                            }
                            @try {
                                if (opts != nil) {
                                    [q commit:arr count:(NSUInteger)count options:opts];
                                } else {
                                    [q commit:arr count:(NSUInteger)count];
                                }
                                ok = YES;
                            } @catch (NSException *ex) {
                                NSLog(@"MTL4CommandQueue async commit failed: %@", ex);
                            }
                            free((void *)arr);
                        }
                        for (uint32_t i = 0u; i < count; ++i) {
                            id rel = CFBridgingRelease(held[i]);
                            (void)rel;
                        }
                        free((void *)held);
                        if (!ok) {
                            if (inflight_box != nil) {
                                atomic_fetch_sub_explicit(&inflight_box->value, 1, memory_order_seq_cst);
                            }
                            if (sem != nil) {
                                dispatch_semaphore_signal(sem);
                            }
                        }
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
                return 0;
            }
            return aspf_mtl4_commit_impl(q, cbs, count, opts, NULL, 0) ? 0 : -1;
        }
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_queue_commit_ex(
    aspf_mtl_t q_h, const aspf_mtl_t *cbs, uint32_t count,
    aspf_mtl_t progress_ev_h, uint64_t progress_val, int32_t prefer_async
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id q = aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0u || !aspf_handle_opt_valid(progress_ev_h)) {
            return -1;
        }
        id sig_ev = progress_ev_h != 0u ? aspf_unwrap(progress_ev_h) : nil;
        if (progress_ev_h != 0u && sig_ev == nil) {
            return -1;
        }
        @autoreleasepool {
            BOOL is_ml = prefer_async != 0;
            AspfQueueAsyncState *st = aspf_queue_async_state(q);
            if (st != nil && aspf_cb_coalesce_enabled() && count <= ASPF_QUEUE_MAX_COALESCE) {
                id in_cbs[ASPF_QUEUE_MAX_COALESCE];
                for (uint32_t i = 0u; i < count; ++i) {
                    in_cbs[i] = aspf_unwrap(cbs[i]);
                    if (in_cbs[i] == nil) {
                        return -1;
                    }
                }
                id fc0 = nil, fc1 = nil, fc2 = nil, fc3 = nil, fsig = nil;
                uint32_t fn = 0u;
                uint64_t fval = 0u;
                BOOL fml = NO;
                id sc0 = nil, sc1 = nil, sc2 = nil, sc3 = nil, ssig = nil;
                uint32_t sn = 0u;
                uint64_t sval = 0u;
                BOOL sml = NO;
                BOOL coalesced = NO;
                AspfDefSigBatch fsigs; fsigs.count = 0u;
                AspfDefSigBatch ssigs; ssigs.count = 0u;
                const void *fq_rels[ASPF_QUEUE_MAX_DEFERRED_SIGS];
                const void *sq_rels[ASPF_QUEUE_MAX_DEFERRED_SIGS];
                uint32_t fq_rel_n = 0u;
                uint32_t sq_rel_n = 0u;
                pthread_mutex_lock(&st->batch_mu);
                if (st->batch_count > 0u) {
                    BOOL need_flush = (is_ml && !st->batch_has_ml)
                        || (st->batch_count + count > ASPF_QUEUE_MAX_COALESCE)
                        || (st->batch_sig_ev != nil && sig_ev != nil && st->batch_sig_ev != sig_ev)
                        || (st->batch_sig_ev != nil && sig_ev == nil);
                    if (!need_flush) {
                        for (uint32_t i = 0u; i < count && !need_flush; ++i) {
                            for (uint32_t j = 0u; j < st->batch_count; ++j) {
                                if (in_cbs[i] == st->batch_cbs[j]) {
                                    need_flush = YES;
                                    break;
                                }
                            }
                        }
                    }
                    if (need_flush) {
                        fn = st->batch_count;
                        fc0 = st->batch_cbs[0]; st->batch_cbs[0] = nil;
                        if (fn > 1u) { fc1 = st->batch_cbs[1]; st->batch_cbs[1] = nil; }
                        if (fn > 2u) { fc2 = st->batch_cbs[2]; st->batch_cbs[2] = nil; }
                        if (fn > 3u) { fc3 = st->batch_cbs[3]; st->batch_cbs[3] = nil; }
                        fml = st->batch_has_ml;
                        fsig = st->batch_sig_ev; st->batch_sig_ev = nil;
                        fval = st->batch_sig_val;
                        st->batch_count = 0u;
                        st->batch_has_ml = NO;
                        st->batch_sig_val = 0u;
                        fq_rel_n = aspf_take_def_sigs_locked(q, st, &fsigs, fq_rels);
                    } else {
                        coalesced = YES;
                    }
                }
                for (uint32_t i = 0u; i < count; ++i) {
                    st->batch_cbs[st->batch_count++] = in_cbs[i];
                }
                if (is_ml) {
                    st->batch_has_ml = YES;
                }
                if (sig_ev != nil) {
                    st->batch_sig_ev = sig_ev;
                    if (progress_val > st->batch_sig_val) {
                        st->batch_sig_val = progress_val;
                    }
                }
                if (st->batch_has_ml || st->batch_count >= ASPF_QUEUE_MAX_COALESCE) {
                    sn = st->batch_count;
                    sc0 = st->batch_cbs[0]; st->batch_cbs[0] = nil;
                    if (sn > 1u) { sc1 = st->batch_cbs[1]; st->batch_cbs[1] = nil; }
                    if (sn > 2u) { sc2 = st->batch_cbs[2]; st->batch_cbs[2] = nil; }
                    if (sn > 3u) { sc3 = st->batch_cbs[3]; st->batch_cbs[3] = nil; }
                    sml = st->batch_has_ml;
                    ssig = st->batch_sig_ev; st->batch_sig_ev = nil;
                    sval = st->batch_sig_val;
                    st->batch_count = 0u;
                    st->batch_has_ml = NO;
                    st->batch_sig_val = 0u;
                    sq_rel_n = aspf_take_def_sigs_locked(q, st, &ssigs, sq_rels);
                }
                pthread_mutex_unlock(&st->batch_mu);
                aspf_release_q_refs(fq_rels, fq_rel_n);
                aspf_release_q_refs(sq_rels, sq_rel_n);
                if (coalesced && aspf_mtl_enc_stats_enabled()) {
                    atomic_fetch_add_explicit(&g_stat_cb_coalesced, 1u, memory_order_relaxed);
                }
                if (fn > 0u && !aspf_queue_submit_small(q, st, fc0, fc1, fc2, fc3, fn, fsig, fval, fml, fsigs)) {
                    aspf_def_sig_batch_release(&ssigs);
                    return -1;
                }
                if (sn > 0u && !aspf_queue_submit_small(q, st, sc0, sc1, sc2, sc3, sn, ssig, sval, sml, ssigs)) {
                    return -1;
                }
                return 0;
            }
            if (!aspf_queue_flush_pending(q)) {
                return -1;
            }
            if (count <= ASPF_QUEUE_MAX_COALESCE) {
                id c0 = aspf_unwrap(cbs[0]);
                id c1 = count > 1u ? aspf_unwrap(cbs[1]) : nil;
                id c2 = count > 2u ? aspf_unwrap(cbs[2]) : nil;
                id c3 = count > 3u ? aspf_unwrap(cbs[3]) : nil;
                if (c0 == nil || (count > 1u && c1 == nil) || (count > 2u && c2 == nil) || (count > 3u && c3 == nil)) {
                    return -1;
                }
                AspfDefSigBatch no_sigs; no_sigs.count = 0u;
                return aspf_queue_submit_small(q, st, c0, c1, c2, c3, count, sig_ev, progress_val, is_ml, no_sigs) ? 0 : -1;
            }
            if (st != nil && st->dq != nil &&
                (aspf_async_commit_all_enabled() ||
                 (is_ml && aspf_async_ml_commit_enabled()) ||
                 atomic_load_explicit(&st->pending, memory_order_acquire) != 0u)) {
                for (uint32_t i = 0u; i < count; ++i) {
                    if (aspf_unwrap(cbs[i]) == nil) {
                        return -1;
                    }
                }
                const void **held = (const void **)calloc((size_t)count, sizeof(void *));
                if (held == NULL) {
                    return -1;
                }
                for (uint32_t i = 0u; i < count; ++i) {
                    held[i] = CFBridgingRetain(aspf_unwrap(cbs[i]));
                }
                if (aspf_mtl_enc_stats_enabled()) {
                    atomic_fetch_add_explicit(&g_stat_cb_batches, 1u, memory_order_relaxed);
                    atomic_fetch_add_explicit(&g_stat_cb_total, count, memory_order_relaxed);
                    atomic_fetch_add_explicit(is_ml ? &g_stat_cb_ml_async : &g_stat_cb_fifo_async, 1u, memory_order_relaxed);
                }
                id<MTL4CommandQueue> mq = (id<MTL4CommandQueue>)q;
                id<MTLEvent> mev = (id<MTLEvent>)sig_ev;
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        __unsafe_unretained id<MTL4CommandBuffer> *arr =
                            (__unsafe_unretained id<MTL4CommandBuffer> *)calloc((size_t)count, sizeof(id));
                        if (arr != NULL) {
                            for (uint32_t i = 0u; i < count; ++i) {
                                arr[i] = (__bridge id<MTL4CommandBuffer>)held[i];
                            }
                            @try {
                                [mq commit:arr count:(NSUInteger)count];
                                if (mev != nil) {
                                    [mq signalEvent:mev value:progress_val];
                                }
                            } @catch (NSException *ex) {
                                NSLog(@"MTL4CommandQueue async commit failed: %@", ex);
                            }
                            free((void *)arr);
                        }
                        for (uint32_t i = 0u; i < count; ++i) {
                            id rel = CFBridgingRelease(held[i]);
                            (void)rel;
                        }
                        free((void *)held);
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
                return 0;
            }
            if (aspf_mtl_enc_stats_enabled()) {
                atomic_fetch_add_explicit(&g_stat_cb_batches, 1u, memory_order_relaxed);
                atomic_fetch_add_explicit(&g_stat_cb_total, count, memory_order_relaxed);
                atomic_fetch_add_explicit(&g_stat_cb_inline, 1u, memory_order_relaxed);
            }
            id<MTL4CommandQueue> mq = (id<MTL4CommandQueue>)q;
            if (!aspf_mtl4_commit_impl(mq, cbs, count, nil, NULL, 0)) {
                return -1;
            }
            if (sig_ev != nil) {
                [mq signalEvent:(id<MTLEvent>)sig_ev value:progress_val];
            }
            return 0;
        }
    ASPF_MTL_AVAIL_POP }
    return -1;
}

void aspf_mtl4_queue_flush(aspf_mtl_t q_h) {
    id q = aspf_unwrap(q_h);
    if (q != nil) {
        (void)aspf_queue_flush_pending(q);
    }
}

int32_t aspf_mtl4_queue_commit_sync(
    aspf_mtl_t q_h, const aspf_mtl_t *cbs, uint32_t count,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0) {
            aspf_write_err_cstr(err, err_cap, "invalid queue or empty command buffer slice");
            return -1;
        }
        @autoreleasepool {
            aspf_queue_drain_async(q);
            dispatch_semaphore_t done = dispatch_semaphore_create(0);
            if (done == nil) {
                aspf_write_err_cstr(err, err_cap, "dispatch_semaphore_create failed");
                return -1;
            }
            __block NSError *fb_err = nil;
            MTL4CommitOptions *opts = [MTL4CommitOptions new];
            if (opts == nil) {
                aspf_write_err_cstr(err, err_cap, "MTL4CommitOptions allocation failed");
                return -1;
            }
            [opts addFeedbackHandler:^(id<MTL4CommitFeedback> feedback) {
                fb_err = feedback.error;
                dispatch_semaphore_signal(done);
            }];
            if (!aspf_mtl4_commit_impl(q, cbs, count, opts, err, err_cap)) {
                return -1;
            }
            dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
            if (fb_err != nil) {
                aspf_write_err_ns(err, err_cap, fb_err, "MTL4 command buffer execution failed");
                return -1;
            }
            return 0;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return -1;
}

aspf_mtl_t aspf_mtl4_allocator_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @autoreleasepool {
            id<MTL4CommandAllocator> alloc = [dev newCommandAllocator];
            aspf_track_owning_device(alloc, dev);
            return aspf_wrap(alloc);
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

void aspf_mtl4_allocator_reset(aspf_mtl_t alloc_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)aspf_unwrap(alloc_h);
        if (alloc != nil) {
            [alloc reset];
        }
    ASPF_MTL_AVAIL_POP }
}

uint64_t aspf_mtl4_allocator_allocated_size(aspf_mtl_t alloc_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)aspf_unwrap(alloc_h);
        return alloc != nil ? [alloc allocatedSize] : 0;
    ASPF_MTL_AVAIL_POP }
    return 0;
}

aspf_mtl_t aspf_mtl4_cb_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @autoreleasepool {
            id<MTL4CommandBuffer> cb = [dev newCommandBuffer];
            aspf_track_owning_device(cb, dev);
            return aspf_wrap(cb);
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

void aspf_mtl4_cb_begin(aspf_mtl_t cb_h, aspf_mtl_t alloc_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)aspf_unwrap(alloc_h);
        if (cb != nil && alloc != nil) {
            [cb beginCommandBufferWithAllocator:alloc];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_cb_end(aspf_mtl_t cb_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb != nil) {
            [cb endCommandBuffer];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_cb_use_residency(aspf_mtl_t cb_h, aspf_mtl_t set_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (cb != nil && set != nil) {
            [cb useResidencySet:set];
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// MTLSharedEvent & MTLSharedEventListener
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_event_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    @autoreleasepool {
        id<MTLSharedEvent> ev = [dev newSharedEvent];
        aspf_track_owning_device(ev, dev);
        return aspf_wrap(ev);
    }
}

uint64_t aspf_mtl_event_signaled_value(aspf_mtl_t ev_h) {
    if (__builtin_expect(ev_h == 0u || (ev_h & 7u) != 0u, 0)) {
        return 0u;
    }
    __unsafe_unretained id<MTLSharedEvent> ev =
        (__bridge id<MTLSharedEvent>)(const void *)(uintptr_t)ev_h;
    aspf_flush_deferred_signal_for_event(ev);
    return [ev signaledValue];
}

void aspf_mtl_event_set_signaled_value(aspf_mtl_t ev_h, uint64_t val) {
    id<MTLSharedEvent> ev = (id<MTLSharedEvent>)aspf_unwrap(ev_h);
    if (ev != nil) {
        aspf_flush_deferred_signal_for_event(ev);
        [ev setSignaledValue:val];
    }
}

int32_t aspf_mtl_event_wait_ms(aspf_mtl_t ev_h, uint64_t val, uint64_t timeout_ms) {
    id<MTLSharedEvent> ev = (id<MTLSharedEvent>)aspf_unwrap(ev_h);
    if (ev == nil) {
        return -1;
    }
    aspf_flush_deferred_signal_for_event(ev);
    if (timeout_ms == UINT64_MAX) {
        while (![ev waitUntilSignaledValue:val timeoutMS:1000]) {
        }
        return 1;
    }
    return [ev waitUntilSignaledValue:val timeoutMS:timeout_ms] ? 1 : 0;
}

aspf_mtl_t aspf_mtl_listener_new(const char *queue_label, int32_t qos_user_interactive) {
    @autoreleasepool {
        const char *label = aspf_cstr_nonempty(queue_label) ? queue_label : "port.mtl.shared_event_listener";
        dispatch_qos_class_t qos = qos_user_interactive != 0
            ? QOS_CLASS_USER_INTERACTIVE
            : QOS_CLASS_DEFAULT;
        dispatch_queue_attr_t attr = dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, qos, 0);
        dispatch_queue_t q = dispatch_queue_create(label, attr);
        if (q == nil) {
            return 0;
        }
        MTLSharedEventListener *listener = [[MTLSharedEventListener alloc] initWithDispatchQueue:q];
        return aspf_wrap(listener);
    }
}

void aspf_mtl_event_notify_atomic_sem(
    aspf_mtl_t ev_h, aspf_mtl_t listener_h, uint64_t target,
    uint64_t completed_addr, uint64_t global_epoch_addr, uint64_t armed_addr,
    uint64_t optional_signal_sem
) {
    id<MTLSharedEvent> ev = (id<MTLSharedEvent>)aspf_unwrap(ev_h);
    MTLSharedEventListener *listener = (MTLSharedEventListener *)aspf_unwrap(listener_h);
    if (ev == nil || listener == nil) {
        return;
    }
    aspf_flush_deferred_signal_for_event(ev);
    if ((completed_addr != 0 && (completed_addr & 7u) != 0) ||
        (global_epoch_addr != 0 && (global_epoch_addr & 7u) != 0) ||
        (armed_addr != 0 && (armed_addr & 7u) != 0) ||
        !aspf_handle_opt_valid(optional_signal_sem)) {
        return;
    }
    @autoreleasepool {
        AspfAtomicBox *completed_box = aspf_unwrap_atomic(completed_addr);
        AspfAtomicBox *epoch_box = aspf_unwrap_atomic(global_epoch_addr);
        AspfAtomicBox *armed_box = aspf_unwrap_atomic(armed_addr);
        dispatch_semaphore_t sem = optional_signal_sem != 0
            ? (dispatch_semaphore_t)aspf_unwrap(optional_signal_sem)
            : nil;
        @try {
            [ev notifyListener:listener atValue:target block:^(id<MTLSharedEvent> shared_event, uint64_t value) {
                (void)shared_event;
                uint64_t actual = value > target ? value : target;
                BOOL bumped = (completed_box == nil);
                if (completed_box != nil) {
                    _Atomic uint64_t *c = &completed_box->value;
                    uint64_t prev = atomic_load_explicit(c, memory_order_relaxed);
                    while (prev < actual &&
                           !atomic_compare_exchange_weak_explicit(
                               c, &prev, actual, memory_order_acq_rel, memory_order_relaxed)) {
                    }
                    bumped = (actual > prev);
                }
                if (bumped && epoch_box != nil) {
                    atomic_fetch_add_explicit(&epoch_box->value, 1, memory_order_release);
                }
                if (armed_box != nil) {
                    uint64_t expected = target;
                    (void)atomic_compare_exchange_strong_explicit(
                        &armed_box->value, &expected, 0, memory_order_release, memory_order_relaxed);
                }
                if (sem != nil) {
                    dispatch_semaphore_signal(sem);
                }
            }];
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
}

void aspf_mtl_event_notify_atomic(
    aspf_mtl_t ev_h, aspf_mtl_t listener_h, uint64_t target,
    uint64_t completed_addr, uint64_t global_epoch_addr, uint64_t armed_addr
) {
    aspf_mtl_event_notify_atomic_sem(ev_h, listener_h, target, completed_addr, global_epoch_addr, armed_addr, 0);
}

// ---------------------------------------------------------------------------
// MTL4Compiler / Archive / Serializer / BinaryFunction / MTLLibrary / MTLFunction
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_compiler_new_with_serializer(
    aspf_mtl_t dev_h, aspf_mtl_t serializer_opt, const char *label,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || !aspf_handle_opt_valid(serializer_opt)) {
            aspf_write_err_cstr(err, err_cap, dev == nil ? "null MTLDevice" : "invalid pipeline data set serializer handle");
            return 0;
        }
        @autoreleasepool {
            MTL4CompilerDescriptor *desc = nil;
            NSString *ns_label = nil;
            NSError *ns_err = nil;
            id<MTL4Compiler> compiler = nil;
            @try {
                desc = [MTL4CompilerDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4CompilerDescriptor allocation failed");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        desc.label = ns_label;
                    }
                    if (serializer_opt != 0) {
                        desc.pipelineDataSetSerializer = (id<MTL4PipelineDataSetSerializer>)aspf_unwrap(serializer_opt);
                    }
                    compiler = [dev newCompilerWithDescriptor:desc error:&ns_err];
                    if (compiler == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newCompilerWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newCompilerWithDescriptor");
                compiler = nil;
            }
            return aspf_wrap(compiler);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_compiler_new(aspf_mtl_t dev_h, char *err, uint32_t err_cap) {
    return aspf_mtl4_compiler_new_with_serializer(dev_h, 0, NULL, err, err_cap);
}

aspf_mtl_t aspf_mtl4_archive_new_from_path(aspf_mtl_t dev_h, const char *path, char *err, uint32_t err_cap) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || !aspf_cstr_nonempty(path)) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice or empty archive path");
            return 0;
        }
        @autoreleasepool {
            NSString *ns_path = [NSString stringWithUTF8String:path];
            if (ns_path == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 archive path");
                return 0;
            }
            NSURL *url = nil;
            NSError *ns_err = nil;
            id<MTL4Archive> archive = nil;
            @try {
                url = [NSURL fileURLWithPath:ns_path];
                archive = [dev newArchiveWithURL:url error:&ns_err];
                if (archive == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newArchiveWithURL failed");
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newArchiveWithURL");
                archive = nil;
            }
            return aspf_wrap(archive);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_serializer_new(aspf_mtl_t dev_h, uint32_t config_flags, char *err, uint32_t err_cap) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice");
            return 0;
        }
        @autoreleasepool {
            MTL4PipelineDataSetSerializerDescriptor *desc = nil;
            id<MTL4PipelineDataSetSerializer> ser = nil;
            @try {
                desc = [MTL4PipelineDataSetSerializerDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4PipelineDataSetSerializerDescriptor allocation failed");
                } else {
                    desc.configuration = config_flags != 0
                        ? (MTL4PipelineDataSetSerializerConfiguration)(NSUInteger)config_flags
                        : MTL4PipelineDataSetSerializerConfigurationCaptureBinaries;
                    ser = [dev newPipelineDataSetSerializerWithDescriptor:desc];
                    if (ser == nil) {
                        aspf_write_err_cstr(err, err_cap, "newPipelineDataSetSerializerWithDescriptor returned nil");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newPipelineDataSetSerializerWithDescriptor");
                ser = nil;
            }
            return aspf_wrap(ser);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

int32_t aspf_mtl4_serializer_write_path(aspf_mtl_t ser_h, const char *path, char *err, uint32_t err_cap) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4PipelineDataSetSerializer> ser = (id<MTL4PipelineDataSetSerializer>)aspf_unwrap(ser_h);
        if (ser == nil || !aspf_cstr_nonempty(path)) {
            aspf_write_err_cstr(err, err_cap, "null serializer or empty path");
            return -1;
        }
        @autoreleasepool {
            NSString *ns_path = [NSString stringWithUTF8String:path];
            if (ns_path == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 serializer output path");
                return -1;
            }
            NSURL *url = nil;
            NSError *ns_err = nil;
            int32_t rc = -1;
            @try {
                url = [NSURL fileURLWithPath:ns_path];
                BOOL ok = [ser serializeAsArchiveAndFlushToURL:url error:&ns_err];
                if (!ok) {
                    aspf_write_err_ns(err, err_cap, ns_err, "serializeAsArchiveAndFlushToURL failed");
                } else {
                    rc = 0;
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "serializeAsArchiveAndFlushToURL");
                rc = -1;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return -1;
}

aspf_mtl_t aspf_mtl4_binary_fn_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt,
    aspf_mtl_t lib_h, const char *fn_name, const char *out_name,
    uint32_t options, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if (!aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(archive_opt) ||
            (compiler == nil && archive == nil) || lib == nil || !aspf_cstr_nonempty(fn_name)) {
            aspf_write_err_cstr(err, err_cap, "invalid binary function arguments");
            return 0;
        }
        @autoreleasepool {
            NSString *fn_ns = aspf_nsstr_opt(fn_name);
            if (fn_ns == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 binary function name");
                return 0;
            }
            NSString *out_ns = aspf_cstr_nonempty(out_name) ? aspf_nsstr_opt(out_name) : fn_ns;
            if (out_ns == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 binary function output name");
                return 0;
            }
            MTL4LibraryFunctionDescriptor *lf = nil;
            MTL4BinaryFunctionDescriptor *desc = nil;
            MTL4CompilerTaskOptions *task_opts = nil;
            NSError *ns_err = nil;
            id<MTL4BinaryFunction> bfn = nil;
            BOOL ready = YES;
            @try {
                lf = [MTL4LibraryFunctionDescriptor new];
                desc = [MTL4BinaryFunctionDescriptor new];
                if (lf == nil || desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "binary function descriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    lf.library = lib;
                    lf.name = fn_ns;
                    desc.functionDescriptor = lf;
                    desc.name = out_ns;
                    desc.options = (MTL4BinaryFunctionOptions)(NSUInteger)options;
                    if (compiler != nil) {
                        if (archive != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            if (task_opts == nil) {
                                aspf_write_err_cstr(err, err_cap, "MTL4CompilerTaskOptions allocation failed");
                                ready = NO;
                            } else {
                                task_opts.lookupArchives = @[archive];
                            }
                        }
                        if (ready) {
                            bfn = [compiler newBinaryFunctionWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                        }
                    } else {
                        bfn = [archive newBinaryFunctionWithDescriptor:desc error:&ns_err];
                    }
                    if (ready && bfn == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newBinaryFunctionWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newBinaryFunctionWithDescriptor");
                bfn = nil;
            }
            return aspf_wrap(bfn);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

uint32_t aspf_mtl4_binary_fn_type(aspf_mtl_t bfn_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4BinaryFunction> bfn = (id<MTL4BinaryFunction>)aspf_unwrap(bfn_h);
        return bfn != nil ? (uint32_t)[bfn functionType] : 0;
    ASPF_MTL_AVAIL_POP }
    return 0;
}

aspf_mtl_t aspf_mtl_library_from_data(aspf_mtl_t dev_h, const uint8_t *data, uint64_t len, char *err, uint32_t err_cap) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || data == NULL || len == 0) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice or empty metallib data");
        return 0;
    }
    @autoreleasepool {
        dispatch_data_t dd = dispatch_data_create(data, (size_t)len, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
        if (dd == nil) {
            aspf_write_err_cstr(err, err_cap, "dispatch_data_create failed");
            return 0;
        }
        NSError *ns_err = nil;
        id<MTLLibrary> lib = nil;
        @try {
            lib = [dev newLibraryWithData:dd error:&ns_err];
            if (lib == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "newLibraryWithData failed");
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newLibraryWithData");
            lib = nil;
        }
        return aspf_wrap(lib);
    }
}

aspf_mtl_t aspf_mtl_library_from_source(
    aspf_mtl_t dev_h, const uint8_t *src, uint64_t len,
    uint32_t lang_version, int32_t math_mode, int32_t round_to_zero,
    char *err, uint32_t err_cap
) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || src == NULL || len == 0) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice or empty MSL source");
        return 0;
    }
    @autoreleasepool {
        NSString *source = [[NSString alloc] initWithBytes:src length:(NSUInteger)len encoding:NSUTF8StringEncoding];
        if (source == nil) {
            aspf_write_err_cstr(err, err_cap, "invalid UTF-8 in MSL source");
            return 0;
        }
        MTLCompileOptions *opts = aspf_make_compile_options(lang_version, math_mode, round_to_zero, err, err_cap);
        if (opts == nil) {
            return 0;
        }
        NSError *ns_err = nil;
        id<MTLLibrary> lib = nil;
        @try {
            lib = [dev newLibraryWithSource:source options:opts error:&ns_err];
            if (lib == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "newLibraryWithSource failed");
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newLibraryWithSource");
            lib = nil;
        }
        return aspf_wrap(lib);
    }
}

aspf_mtl_t aspf_mtl4_compiler_library_from_source(
    aspf_mtl_t compiler_h, const char *name, const uint8_t *src, uint64_t len,
    uint32_t lang_version, int32_t math_mode, int32_t round_to_zero,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_h);
        if (compiler == nil || src == NULL || len == 0) {
            aspf_write_err_cstr(err, err_cap, "null MTL4Compiler or empty MSL source");
            return 0;
        }
        @autoreleasepool {
            NSString *source = [[NSString alloc] initWithBytes:src length:(NSUInteger)len encoding:NSUTF8StringEncoding];
            if (source == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 in MSL source");
                return 0;
            }
            MTLCompileOptions *opts = aspf_make_compile_options(lang_version, math_mode, round_to_zero, err, err_cap);
            if (opts == nil) {
                return 0;
            }
            MTL4LibraryDescriptor *desc = nil;
            NSError *ns_err = nil;
            id<MTLLibrary> lib = nil;
            @try {
                desc = [MTL4LibraryDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4LibraryDescriptor allocation failed");
                } else {
                    desc.source = source;
                    desc.options = opts;
                    desc.name = aspf_nsstr_opt(name);
                    lib = [compiler newLibraryWithDescriptor:desc error:&ns_err];
                    if (lib == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "MTL4Compiler newLibraryWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTL4Compiler newLibraryWithDescriptor");
                lib = nil;
            }
            return aspf_wrap(lib);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl_library_new_function(aspf_mtl_t lib_h, const char *name) {
    id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
    if (lib == nil || !aspf_cstr_nonempty(name)) {
        return 0;
    }
    @autoreleasepool {
        NSString *ns_name = [NSString stringWithUTF8String:name];
        if (ns_name == nil) {
            return 0;
        }
        return aspf_wrap([lib newFunctionWithName:ns_name]);
    }
}

uint32_t aspf_mtl_function_type(aspf_mtl_t fn_h) {
    id<MTLFunction> fn = (id<MTLFunction>)aspf_unwrap(fn_h);
    return fn != nil ? (uint32_t)[fn functionType] : 0;
}

int32_t aspf_mtl_runtime_supports_msl41(void) {
    static dispatch_once_t once;
    static int32_t supported = 0;
    dispatch_once(&once, ^{
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            @autoreleasepool {
                id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
                if (dev == nil) {
                    return;
                }
                MTLCompileOptions *opts = nil;
                NSError *ns_err = nil;
                id<MTLLibrary> lib = nil;
                @try {
                    opts = [MTLCompileOptions new];
                    if (opts != nil) {
                        opts.languageVersion = MTLLanguageVersion4_1;
                        lib = [dev newLibraryWithSource:@"kernel void _pf_m41_probe() {}"
                                                options:opts
                                                  error:&ns_err];
                        supported = (lib != nil) ? 1 : 0;
                    }
                } @catch (NSException *ex) {
                    (void)ex;
                    supported = 0;
                }
            }
        ASPF_MTL_AVAIL_POP }
    });
    return supported;
}

int32_t aspf_mtl_supports_rtz_fp_conversion(void) {
    static dispatch_once_t once;
    static int32_t avail = 0;
    dispatch_once(&once, ^{
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            @autoreleasepool {
                // MTLCompileOptions is a class cluster (alloc yields MTLCompileOptionsInternal),
                // so probe an instance rather than [MTLCompileOptions instancesRespondToSelector:].
                MTLCompileOptions *opts = [MTLCompileOptions new];
                avail = (opts != nil && [opts respondsToSelector:@selector(setFloatingPointConversionRoundingMode:)]) ? 1 : 0;
            }
        ASPF_MTL_AVAIL_POP }
    });
    return avail;
}

// ---------------------------------------------------------------------------
// MTLBuffer, MTLTexture & MTLFence
// ---------------------------------------------------------------------------
static inline MTLStorageMode aspf_options_storage_mode(uint32_t options) {
    return (MTLStorageMode)((options & (uint32_t)MTLResourceStorageModeMask) >> MTLResourceStorageModeShift);
}

static inline BOOL aspf_storage_cpu_inaccessible(MTLStorageMode sm) {
    return sm == MTLStorageModePrivate || sm == MTLStorageModeMemoryless;
}

aspf_mtl_t aspf_mtl_buffer_new(aspf_mtl_t dev_h, uint64_t len, uint32_t options, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || len == 0 || aspf_options_storage_mode(options) == MTLStorageModeMemoryless) {
        return 0;
    }
    @autoreleasepool {
        id<MTLBuffer> buf = nil;
        NSString *ns_label = nil;
        @try {
            buf = [dev newBufferWithLength:(NSUInteger)len options:(MTLResourceOptions)(NSUInteger)options];
            if (buf != nil) {
                ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) {
                    buf.label = ns_label;
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            buf = nil;
        }
        return aspf_wrap(buf);
    }
}

aspf_mtl_t aspf_mtl_buffer_new_with_bytes(aspf_mtl_t dev_h, const uint8_t *bytes, uint64_t len, uint32_t options, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || bytes == NULL || len == 0) {
        return 0;
    }
    if (aspf_storage_cpu_inaccessible(aspf_options_storage_mode(options))) {
        return 0;
    }
    @autoreleasepool {
        id<MTLBuffer> buf = nil;
        NSString *ns_label = nil;
        @try {
            buf = [dev newBufferWithBytes:bytes length:(NSUInteger)len options:(MTLResourceOptions)(NSUInteger)options];
            if (buf != nil) {
                ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) {
                    buf.label = ns_label;
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            buf = nil;
        }
        return aspf_wrap(buf);
    }
}

uint64_t aspf_mtl_buffer_contents(aspf_mtl_t buf_h) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    if (buf == nil || aspf_storage_cpu_inaccessible(buf.storageMode)) {
        return 0;
    }
    return (uint64_t)(uintptr_t)[buf contents];
}

uint64_t aspf_mtl_buffer_gpu_address(aspf_mtl_t buf_h) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    return buf != nil ? [buf gpuAddress] : 0;
}

uint64_t aspf_mtl_buffer_length(aspf_mtl_t buf_h) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    return buf != nil ? (uint64_t)[buf length] : 0;
}

int32_t aspf_mtl_buffer_write(aspf_mtl_t buf_h, uint64_t offset, const uint8_t *src, uint64_t len) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    if (buf == nil || aspf_storage_cpu_inaccessible(buf.storageMode)) {
        return -1;
    }
    uint64_t total = (uint64_t)[buf length];
    if (offset > total || len > total - offset) {
        return -2;
    }
    if (len == 0) {
        return 0;
    }
    if (src == NULL) {
        return -1;
    }
    uint8_t *dst = (uint8_t *)[buf contents];
    if (dst == NULL) {
        return -1;
    }
    memcpy(dst + offset, src, (size_t)len);
    return 0;
}

int32_t aspf_mtl_buffer_read(aspf_mtl_t buf_h, uint64_t offset, uint8_t *dst, uint64_t len) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    if (buf == nil || aspf_storage_cpu_inaccessible(buf.storageMode)) {
        return -1;
    }
    uint64_t total = (uint64_t)[buf length];
    if (offset > total || len > total - offset) {
        return -2;
    }
    if (len == 0) {
        return 0;
    }
    if (dst == NULL) {
        return -1;
    }
    const uint8_t *src = (const uint8_t *)[buf contents];
    if (src == NULL) {
        return -1;
    }
    memcpy(dst, src + offset, (size_t)len);
    return 0;
}

static inline MTLTextureSwizzleChannels aspf_unpack_swizzle(uint32_t packed) {
    return MTLTextureSwizzleChannelsMake(
        (MTLTextureSwizzle)(packed & 0xFFu),
        (MTLTextureSwizzle)((packed >> 8) & 0xFFu),
        (MTLTextureSwizzle)((packed >> 16) & 0xFFu),
        (MTLTextureSwizzle)((packed >> 24) & 0xFFu)
    );
}

static MTLTextureDescriptor *aspf_make_tex_desc(const aspf_mtl_tex_desc_t *desc) {
    if (desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0) {
        return nil;
    }
    MTLTextureDescriptor *td = [MTLTextureDescriptor new];
    if (td == nil) {
        return nil;
    }
    td.textureType = (MTLTextureType)(NSUInteger)desc->texture_type;
    td.pixelFormat = (MTLPixelFormat)(NSUInteger)desc->pixel_format;
    td.width = (NSUInteger)desc->width;
    td.height = (NSUInteger)desc->height;
    td.depth = (NSUInteger)desc->depth;
    td.mipmapLevelCount = (NSUInteger)(desc->mipmap_level_count > 0 ? desc->mipmap_level_count : 1);
    td.sampleCount = (NSUInteger)(desc->sample_count > 0 ? desc->sample_count : 1);
    td.arrayLength = (NSUInteger)(desc->array_length > 0 ? desc->array_length : 1);
    td.storageMode = (MTLStorageMode)(NSUInteger)desc->storage_mode;
    td.usage = (MTLTextureUsage)(NSUInteger)desc->usage;
    td.hazardTrackingMode = (MTLHazardTrackingMode)(NSUInteger)desc->hazard_tracking_mode;
    if (desc->has_swizzle != 0) {
        td.swizzle = aspf_unpack_swizzle(desc->swizzle_rgba_packed);
    }
    return td;
}

static BOOL aspf_pixel_format_geom(MTLPixelFormat fmt, uint32_t *bw, uint32_t *bh, uint32_t *bpb) {
    *bw = 1;
    *bh = 1;
    // Use numeric values for macOS 27.0+ and deprecated formats to stay warning-free on all targets.
    switch ((uint32_t)fmt) {
        // 1 byte per pixel
        case 1: case 10: case 11: case 12: case 13: case 14: case 253:
            *bpb = 1; return YES;
        // 2 bytes per pixel
        case 20: case 22: case 23: case 24: case 25:
        case 30: case 31: case 32: case 33: case 34:
        case 40: case 41: case 42: case 43: case 250:
            *bpb = 2; return YES;
        // 3 bytes per pixel (RGB8*, macOS 27.0+)
        case 45: case 46: case 47: case 48:
            *bpb = 3; return YES;
        // 4 bytes per pixel
        case 53: case 54: case 55:
        case 60: case 62: case 63: case 64: case 65:
        case 70: case 71: case 72: case 73: case 74:
        case 80: case 81:
        case 90: case 91: case 92: case 93: case 94:
        case 252: case 255: case 262: case 554: case 555:
            *bpb = 4; return YES;
        // 6 bytes per pixel (RGB16*, macOS 27.0+)
        case 95: case 96: case 97: case 98: case 99:
            *bpb = 6; return YES;
        // 8 bytes per pixel
        case 103: case 104: case 105:
        case 110: case 112: case 113: case 114: case 115:
        case 260: case 261: case 552: case 553:
            *bpb = 8; return YES;
        // 12 bytes per pixel (RGB32*, macOS 27.0+)
        case 120: case 121: case 122:
            *bpb = 12; return YES;
        // 16 bytes per pixel
        case 123: case 124: case 125:
            *bpb = 16; return YES;
        // Packed 422 (2x1 block, 4 bytes)
        case 240: case 241:
            *bw = 2; *bh = 1; *bpb = 4; return YES;
        // BC1 / BC4 (4x4, 8 bytes)
        case 130: case 131: case 140: case 141:
            *bw = 4; *bh = 4; *bpb = 8; return YES;
        // BC2 / BC3 / BC5 / BC6H / BC7 (4x4, 16 bytes)
        case 132: case 133: case 134: case 135:
        case 142: case 143: case 150: case 151: case 152: case 153:
            *bw = 4; *bh = 4; *bpb = 16; return YES;
        // EAC / ETC2 (4x4, 8 bytes)
        case 170: case 172: case 180: case 181: case 182: case 183:
            *bw = 4; *bh = 4; *bpb = 8; return YES;
        // EAC (4x4, 16 bytes)
        case 174: case 176: case 178: case 179:
            *bw = 4; *bh = 4; *bpb = 16; return YES;
        // ASTC sRGB / LDR / HDR (16 bytes per block)
        case 186: case 204: case 222: *bw = 4;  *bh = 4;  *bpb = 16; return YES;
        case 187: case 205: case 223: *bw = 5;  *bh = 4;  *bpb = 16; return YES;
        case 188: case 206: case 224: *bw = 5;  *bh = 5;  *bpb = 16; return YES;
        case 189: case 207: case 225: *bw = 6;  *bh = 5;  *bpb = 16; return YES;
        case 190: case 208: case 226: *bw = 6;  *bh = 6;  *bpb = 16; return YES;
        case 192: case 210: case 228: *bw = 8;  *bh = 5;  *bpb = 16; return YES;
        case 193: case 211: case 229: *bw = 8;  *bh = 6;  *bpb = 16; return YES;
        case 194: case 212: case 230: *bw = 8;  *bh = 8;  *bpb = 16; return YES;
        case 195: case 213: case 231: *bw = 10; *bh = 5;  *bpb = 16; return YES;
        case 196: case 214: case 232: *bw = 10; *bh = 6;  *bpb = 16; return YES;
        case 197: case 215: case 233: *bw = 10; *bh = 8;  *bpb = 16; return YES;
        case 198: case 216: case 234: *bw = 10; *bh = 10; *bpb = 16; return YES;
        case 199: case 217: case 235: *bw = 12; *bh = 10; *bpb = 16; return YES;
        case 200: case 218: case 236: *bw = 12; *bh = 12; *bpb = 16; return YES;
        default:
            return NO;
    }
}

static inline uint64_t aspf_tex_slice_count(id<MTLTexture> tex) {
    uint64_t arr = (uint64_t)tex.arrayLength;
    MTLTextureType tt = tex.textureType;
    uint64_t mult = (tt == MTLTextureTypeCube || tt == MTLTextureTypeCubeArray) ? 6u : 1u;
    if (arr == 0 || mult > UINT64_MAX / arr) {
        return 0;
    }
    return arr * mult;
}

static inline uint64_t aspf_mip_dim(uint64_t base, uint32_t mip) {
    if (mip >= 64u) {
        return 1u;
    }
    uint64_t v = base >> mip;
    return v > 0u ? v : 1u;
}

static inline BOOL aspf_tex_region_in_bounds(
    id<MTLTexture> tex, uint32_t slice, uint32_t mip,
    uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d
) {
    if ((uint64_t)mip >= (uint64_t)tex.mipmapLevelCount) {
        return NO;
    }
    uint64_t slices = aspf_tex_slice_count(tex);
    if (slices == 0 || (uint64_t)slice >= slices) {
        return NO;
    }
    uint64_t mw = aspf_mip_dim((uint64_t)tex.width, mip);
    uint64_t mh = aspf_mip_dim((uint64_t)tex.height, mip);
    uint64_t md = aspf_mip_dim((uint64_t)tex.depth, mip);
    return (uint64_t)x + (uint64_t)w <= mw &&
           (uint64_t)y + (uint64_t)h <= mh &&
           (uint64_t)z + (uint64_t)d <= md;
}

static int32_t aspf_validate_tex_cpu_region(
    id<MTLTexture> tex, uint32_t x, uint32_t y, uint32_t z,
    uint32_t w, uint32_t h, uint32_t d, uint32_t mip, uint32_t slice,
    const void *buf, uint64_t buf_len, uint64_t bpr, uint64_t bpi
) {
    if (tex == nil || buf == NULL || w == 0 || h == 0 || d == 0) {
        return -1;
    }
    if (tex.storageMode != MTLStorageModeShared || tex.sampleCount > 1) {
        return -1;
    }
    if (!aspf_tex_region_in_bounds(tex, slice, mip, x, y, z, w, h, d)) {
        return -2;
    }
    uint32_t bw = 1, bh = 1, bpb = 0;
    if (!aspf_pixel_format_geom(tex.pixelFormat, &bw, &bh, &bpb)) {
        return -1;
    }
    if ((x % bw) != 0 || (y % bh) != 0) {
        return -1;
    }
    uint64_t cols = ((uint64_t)w + (uint64_t)(bw - 1u)) / (uint64_t)bw;
    uint64_t rows = ((uint64_t)h + (uint64_t)(bh - 1u)) / (uint64_t)bh;
    uint64_t row_bytes = 0;
    if (__builtin_mul_overflow(cols, (uint64_t)bpb, &row_bytes)) {
        return -2;
    }
    if ((bpr != 0 && bpr < row_bytes) || (rows > 1 && bpr < row_bytes) || (d > 1 && bpr < row_bytes)) {
        return -1;
    }
    if (d > 1) {
        uint64_t min_bpi = 0;
        if (__builtin_mul_overflow(rows, bpr, &min_bpi)) {
            return -2;
        }
        if (bpi < min_bpi) {
            return -1;
        }
    }
    uint64_t t_depth = 0;
    uint64_t t_rows = 0;
    uint64_t required = 0;
    if (__builtin_mul_overflow((uint64_t)(d - 1u), bpi, &t_depth) ||
        __builtin_mul_overflow(rows - 1u, bpr, &t_rows) ||
        __builtin_add_overflow(t_depth, t_rows, &required) ||
        __builtin_add_overflow(required, row_bytes, &required)) {
        return -2;
    }
    if (buf_len < required) {
        return -2;
    }
    return 0;
}

aspf_mtl_t aspf_mtl_texture_new(aspf_mtl_t dev_h, const aspf_mtl_tex_desc_t *desc, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0) {
        return 0;
    }
    @autoreleasepool {
        MTLTextureDescriptor *td = nil;
        id<MTLTexture> tex = nil;
        NSString *ns_label = nil;
        @try {
            td = aspf_make_tex_desc(desc);
            if (td != nil) {
                tex = [dev newTextureWithDescriptor:td];
                if (tex != nil) {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        tex.label = ns_label;
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            tex = nil;
        }
        return aspf_wrap(tex);
    }
}

uint64_t aspf_mtl_texture_gpu_resource_id(aspf_mtl_t tex_h) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    return tex != nil ? [tex gpuResourceID]._impl : 0;
}

int32_t aspf_mtl_texture_replace_region(
    aspf_mtl_t tex_h, uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint32_t mip, uint32_t slice, const uint8_t *bytes, uint64_t bytes_len, uint64_t bpr, uint64_t bpi
) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    int32_t rc = aspf_validate_tex_cpu_region(tex, x, y, z, w, h, d, mip, slice, bytes, bytes_len, bpr, bpi);
    if (rc != 0) {
        return rc;
    }
    MTLRegion region = MTLRegionMake3D((NSUInteger)x, (NSUInteger)y, (NSUInteger)z,
                                       (NSUInteger)w, (NSUInteger)h, (NSUInteger)d);
    @try {
        [tex replaceRegion:region
               mipmapLevel:(NSUInteger)mip
                     slice:(NSUInteger)slice
                 withBytes:bytes
               bytesPerRow:(NSUInteger)bpr
             bytesPerImage:(NSUInteger)bpi];
    } @catch (NSException *ex) {
        (void)ex;
        rc = -1;
    }
    return rc;
}

int32_t aspf_mtl_texture_get_bytes(
    aspf_mtl_t tex_h, uint8_t *dst, uint64_t dst_len, uint64_t bpr, uint64_t bpi,
    uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint32_t mip, uint32_t slice
) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    int32_t rc = aspf_validate_tex_cpu_region(tex, x, y, z, w, h, d, mip, slice, dst, dst_len, bpr, bpi);
    if (rc != 0) {
        return rc;
    }
    MTLRegion region = MTLRegionMake3D((NSUInteger)x, (NSUInteger)y, (NSUInteger)z,
                                       (NSUInteger)w, (NSUInteger)h, (NSUInteger)d);
    @try {
        [tex getBytes:dst
          bytesPerRow:(NSUInteger)bpr
        bytesPerImage:(NSUInteger)bpi
           fromRegion:region
          mipmapLevel:(NSUInteger)mip
                slice:(NSUInteger)slice];
    } @catch (NSException *ex) {
        (void)ex;
        rc = -1;
    }
    return rc;
}

int32_t aspf_mtl_supports_tex_view_min_lod(void) {
    static dispatch_once_t once;
    static int32_t avail = 0;
    dispatch_once(&once, ^{
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            Class cls = NSClassFromString(@"MTLTextureViewDescriptor");
            if (cls != Nil && [cls instancesRespondToSelector:@selector(setMinLOD:)]) {
                avail = 1;
            }
        ASPF_MTL_AVAIL_POP }
    });
    return avail;
}

uint32_t aspf_mtl_supports_compute_scheduling(void) {
    static dispatch_once_t once;
    static uint32_t mask = 0;
    dispatch_once(&once, ^{
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            Class cls = NSClassFromString(@"MTL4ComputePipelineDescriptor");
            if (cls != Nil) {
                if ([cls instancesRespondToSelector:@selector(setForwardProgressUsage:)]) {
                    mask |= 1u << 0;
                }
                if ([cls instancesRespondToSelector:@selector(setContentionRelief:)]) {
                    mask |= 1u << 1;
                }
                if ([cls instancesRespondToSelector:@selector(setOptimizeForPersistentKernel:)]) {
                    mask |= 1u << 2;
                }
            }
        ASPF_MTL_AVAIL_POP }
    });
    return mask;
}

aspf_mtl_t aspf_mtl_texture_new_view(
    aspf_mtl_t tex_h, uint32_t pixel_format, uint32_t tex_type,
    uint32_t level_loc, uint32_t level_len, uint32_t slice_loc, uint32_t slice_len,
    uint32_t swizzle_rgba_packed, float min_lod
) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    if (tex == nil || level_len == 0 || slice_len == 0 || isnan(min_lod)) {
        return 0;
    }
    if (min_lod >= 0.0f && !isfinite(min_lod)) {
        return 0;
    }
    @autoreleasepool {
        NSRange levels = NSMakeRange((NSUInteger)level_loc, (NSUInteger)level_len);
        NSRange slices = NSMakeRange((NSUInteger)slice_loc, (NSUInteger)slice_len);
        MTLTextureSwizzleChannels sw = aspf_unpack_swizzle(swizzle_rgba_packed);
        id<MTLTexture> view = nil;
        if (min_lod >= 0.0f) {
            if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                if (!aspf_mtl_supports_tex_view_min_lod() ||
                    !ASPF_RESPONDS(tex, newTextureViewWithDescriptor:)) {
                    return 0;
                }
                MTLTextureViewDescriptor *vd = nil;
                @try {
                    vd = [MTLTextureViewDescriptor new];
                    if (vd != nil) {
                        vd.pixelFormat = (MTLPixelFormat)(NSUInteger)pixel_format;
                        vd.textureType = (MTLTextureType)(NSUInteger)tex_type;
                        vd.levelRange = levels;
                        vd.sliceRange = slices;
                        vd.swizzle = sw;
                        vd.minLOD = min_lod;
                        view = [tex newTextureViewWithDescriptor:vd];
                    }
                } @catch (NSException *ex) {
                    (void)ex;
                    view = nil;
                }
                return aspf_wrap(view);
            ASPF_MTL_AVAIL_POP }
            return 0;
        }
        @try {
            view = [tex newTextureViewWithPixelFormat:(MTLPixelFormat)(NSUInteger)pixel_format
                                          textureType:(MTLTextureType)(NSUInteger)tex_type
                                               levels:levels
                                               slices:slices
                                              swizzle:sw];
        } @catch (NSException *ex) {
            (void)ex;
            view = nil;
        }
        return aspf_wrap(view);
    }
}

aspf_mtl_t aspf_mtl_fence_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    @autoreleasepool {
        return aspf_wrap([dev newFence]);
    }
}

// ---------------------------------------------------------------------------
// MTLSamplerState & MTL4ArgumentTable
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_sampler_new(aspf_mtl_t dev_h, const aspf_mtl_sampler_desc_t *desc) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL) {
        return 0;
    }
    @autoreleasepool {
        MTLSamplerDescriptor *sd = nil;
        id<MTLSamplerState> smp = nil;
        @try {
            sd = [MTLSamplerDescriptor new];
            if (sd != nil) {
                sd.minFilter = (MTLSamplerMinMagFilter)(NSUInteger)desc->min_filter;
                sd.magFilter = (MTLSamplerMinMagFilter)(NSUInteger)desc->mag_filter;
                sd.mipFilter = (MTLSamplerMipFilter)(NSUInteger)desc->mip_filter;
                sd.sAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->s_addr;
                sd.tAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->t_addr;
                sd.rAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->r_addr;
                sd.supportArgumentBuffers = desc->support_arg_buffers != 0;
                smp = [dev newSamplerStateWithDescriptor:sd];
            }
        } @catch (NSException *ex) {
            (void)ex;
            smp = nil;
        }
        return aspf_wrap(smp);
    }
}

uint64_t aspf_mtl_sampler_gpu_resource_id(aspf_mtl_t smp_h) {
    id<MTLSamplerState> smp = (id<MTLSamplerState>)aspf_unwrap(smp_h);
    return smp != nil ? [smp gpuResourceID]._impl : 0;
}

aspf_mtl_t aspf_mtl4_arg_table_new_v2(
    aspf_mtl_t dev_h, uint32_t max_bufs, uint32_t max_texs, uint32_t max_smps,
    int32_t init_bindings, int32_t support_attr_strides, const char *label,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice");
            return 0;
        }
        @autoreleasepool {
            MTL4ArgumentTableDescriptor *desc = nil;
            NSString *ns_label = nil;
            NSError *ns_err = nil;
            id<MTL4ArgumentTable> tbl = nil;
            @try {
                desc = [MTL4ArgumentTableDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4ArgumentTableDescriptor allocation failed");
                } else {
                    desc.maxBufferBindCount = (NSUInteger)max_bufs;
                    desc.maxTextureBindCount = (NSUInteger)max_texs;
                    desc.maxSamplerStateBindCount = (NSUInteger)max_smps;
                    desc.initializeBindings = init_bindings != 0;
                    desc.supportAttributeStrides = support_attr_strides != 0;
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        desc.label = ns_label;
                    }
                    tbl = [dev newArgumentTableWithDescriptor:desc error:&ns_err];
                    if (tbl == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newArgumentTableWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newArgumentTableWithDescriptor");
                tbl = nil;
            }
            return aspf_wrap(tbl);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_arg_table_new(
    aspf_mtl_t dev_h, uint32_t max_bufs, uint32_t max_texs, uint32_t max_smps,
    int32_t init_bindings, char *err, uint32_t err_cap
) {
    return aspf_mtl4_arg_table_new_v2(dev_h, max_bufs, max_texs, max_smps, init_bindings, 0, NULL, err, err_cap);
}

void aspf_mtl4_arg_table_set_address(aspf_mtl_t tbl_h, uint64_t gpu_addr, uint32_t idx) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setAddress:gpu_addr atIndex:(NSUInteger)idx];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_arg_table_set_texture(aspf_mtl_t tbl_h, uint64_t res_id, uint32_t idx) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setTexture:aspf_resource_id_from_u64(res_id) atIndex:(NSUInteger)idx];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_arg_table_set_sampler(aspf_mtl_t tbl_h, uint64_t res_id, uint32_t idx) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setSamplerState:aspf_resource_id_from_u64(res_id) atIndex:(NSUInteger)idx];
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// MTL4 Render / Compute Pipelines & Encoders
// ---------------------------------------------------------------------------
API_AVAILABLE(macos(26.0), ios(26.0))
static void aspf_apply_pipeline_options(MTL4PipelineDescriptor *desc, id<MTLDevice> dev, const char *label) {
    MTL4PipelineOptions *popts = [MTL4PipelineOptions new];
    if (popts != nil) {
        BOOL sv = dev != nil && aspf_mtl_device_is_shader_validation_active((aspf_mtl_t)(uintptr_t)(__bridge const void *)dev) != 0;
        popts.shaderValidation = sv ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
        popts.shaderReflection = MTL4ShaderReflectionNone;
        desc.options = popts;
    }
    NSString *ns_label = aspf_nsstr_opt(label);
    if (ns_label != nil) {
        desc.label = ns_label;
    }
}

static id aspf_unwrap_base_object(id obj) {
    id cur = obj;
    SEL base_sel = @selector(baseObject);
    for (int depth = 0; depth < 8 && cur != nil; ++depth) {
        if (![cur respondsToSelector:base_sel]) {
            break;
        }
        id next = ((id (*)(id, SEL))objc_msgSend)(cur, base_sel);
        if (next == nil || next == cur) {
            break;
        }
        cur = next;
    }
    return cur;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static BOOL aspf_check_compiler_serializer(
    id<MTL4Compiler> compiler, aspf_mtl_t serializer_opt, char *err, uint32_t err_cap
) {
    if (serializer_opt == 0) {
        return YES;
    }
    id expected = aspf_unwrap(serializer_opt);
    if (compiler == nil ||
        aspf_unwrap_base_object(compiler.pipelineDataSetSerializer) != aspf_unwrap_base_object(expected)) {
        aspf_write_err_cstr(
            err, err_cap,
            "MTL4 pipeline serializer must be attached at MTL4Compiler creation (aspf_mtl4_compiler_new_with_serializer)"
        );
        return NO;
    }
    return YES;
}

static aspf_mtl_t aspf_mtl4_render_pso_impl(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib_h, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_t *layouts_v1, const aspf_mtl_vtx_layout_v2_t *layouts_v2,
    const aspf_mtl_vtx_layout_v3_t *layouts_v3, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts, BOOL is_v2,
    const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> vs_lib = (id<MTLLibrary>)aspf_unwrap(vs_lib_h);
        if (!aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(archive_opt) ||
            !aspf_handle_opt_valid(serializer_opt) || !aspf_handle_opt_valid(fs_lib_opt) ||
            (compiler == nil && archive == nil) || vs_lib == nil || !aspf_cstr_nonempty(vs_name) || opts == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO arguments (need compiler/archive and vertex function)");
            return 0;
        }
        BOOL has_fs_lib = (fs_lib_opt != 0);
        BOOL has_fs_name = aspf_cstr_nonempty(fs_name_opt);
        if (has_fs_lib != has_fs_name) {
            aspf_write_err_cstr(err, err_cap, "mismatched fragment library and fragment function name");
            return 0;
        }
        BOOL has_layout_ptr = (layouts_v3 != NULL) || (is_v2 ? (layouts_v2 != NULL) : (layouts_v1 != NULL));
        if ((attr_count > 0 && attrs == NULL) ||
            (layout_count > 0 && !has_layout_ptr) ||
            (color_count > 0 && colors == NULL) ||
            color_count > 8u) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO descriptor array pointer or color count > 8");
            return 0;
        }
        for (uint32_t i = 0; i < attr_count; ++i) {
            if (attrs[i].index >= 31u || attrs[i].buffer_index >= 31u) {
                aspf_write_err_cstr(err, err_cap, "vertex attribute index or buffer_index >= 31");
                return 0;
            }
        }
        for (uint32_t i = 0; i < layout_count; ++i) {
            uint32_t bi = layouts_v3 != NULL ? layouts_v3[i].buffer_index
                                             : (is_v2 ? layouts_v2[i].buffer_index : layouts_v1[i].buffer_index);
            if (bi >= 31u) {
                aspf_write_err_cstr(err, err_cap, "vertex layout buffer_index >= 31");
                return 0;
            }
            if (layouts_v3 != NULL || is_v2) {
                uint32_t sf = layouts_v3 != NULL ? layouts_v3[i].step_function : layouts_v2[i].step_function;
                uint32_t sr = layouts_v3 != NULL ? layouts_v3[i].step_rate : layouts_v2[i].step_rate;
                if (sf > 2u || (sf == 0u && sr != 0u) || (sf != 0u && sr == 0u)) {
                    aspf_write_err_cstr(err, err_cap, "invalid vertex layout step_function or step_rate");
                    return 0;
                }
            }
        }
        if (is_v2) {
            if (opts->topology_class > 3u || opts->alpha_to_coverage > 1u || opts->alpha_to_one > 1u ||
                opts->rasterization_enabled > 1u || opts->color_mapping_state > 1u || opts->support_icb > 1u) {
                aspf_write_err_cstr(err, err_cap, "invalid render PSO v2 option enum value");
                return 0;
            }
            for (uint32_t i = 0; i < color_count; ++i) {
                if (colors[i].blend_enable > 2u) {
                    aspf_write_err_cstr(err, err_cap, "invalid color attachment blend_enable (> 2)");
                    return 0;
                }
            }
        }
        @autoreleasepool {
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return 0;
            }
            NSString *vs_ns = aspf_nsstr_opt(vs_name);
            if (vs_ns == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 vertex function name");
                return 0;
            }
            NSString *fs_ns = nil;
            if (has_fs_name) {
                fs_ns = aspf_nsstr_opt(fs_name_opt);
                if (fs_ns == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 fragment function name");
                    return 0;
                }
            }
            MTL4RenderPipelineDescriptor *desc = nil;
            MTL4LibraryFunctionDescriptor *vs_fn = nil;
            MTL4LibraryFunctionDescriptor *fs_fn = nil;
            MTLVertexDescriptor *vd = nil;
            MTLVertexAttributeDescriptor *attr_d = nil;
            MTLVertexBufferLayoutDescriptor *lay_d = nil;
            MTL4RenderPipelineColorAttachmentDescriptor *ca = nil;
            MTL4CompilerTaskOptions *task_opts = nil;
            NSError *ns_err = nil;
            id<MTLRenderPipelineState> pso = nil;
            BOOL ready = YES;
            @try {
                desc = [MTL4RenderPipelineDescriptor new];
                vs_fn = [MTL4LibraryFunctionDescriptor new];
                if (desc == nil || vs_fn == nil) {
                    aspf_write_err_cstr(err, err_cap, "render PSO descriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    vs_fn.library = vs_lib;
                    vs_fn.name = vs_ns;
                    desc.vertexFunctionDescriptor = vs_fn;

                    if (has_fs_lib) {
                        fs_fn = [MTL4LibraryFunctionDescriptor new];
                        if (fs_fn == nil) {
                            aspf_write_err_cstr(err, err_cap, "fragment function descriptor allocation failed");
                            ready = NO;
                        } else {
                            fs_fn.library = (id<MTLLibrary>)aspf_unwrap(fs_lib_opt);
                            fs_fn.name = fs_ns;
                            desc.fragmentFunctionDescriptor = fs_fn;
                        }
                    }
                }
                if (ready && (attr_count > 0 || layout_count > 0)) {
                    vd = [MTLVertexDescriptor new];
                    if (vd == nil) {
                        aspf_write_err_cstr(err, err_cap, "MTLVertexDescriptor allocation failed");
                        ready = NO;
                    } else {
                        for (uint32_t i = 0; i < attr_count; ++i) {
                            attr_d = vd.attributes[attrs[i].index];
                            attr_d.format = (MTLVertexFormat)(NSUInteger)attrs[i].format;
                            attr_d.offset = (NSUInteger)attrs[i].offset;
                            attr_d.bufferIndex = (NSUInteger)attrs[i].buffer_index;
                        }
                        for (uint32_t i = 0; i < layout_count; ++i) {
                            if (layouts_v3 != NULL) {
                                lay_d = vd.layouts[layouts_v3[i].buffer_index];
                                lay_d.stride = (NSUInteger)layouts_v3[i].stride;
                                lay_d.stepFunction = (MTLVertexStepFunction)(NSUInteger)layouts_v3[i].step_function;
                                lay_d.stepRate = (NSUInteger)layouts_v3[i].step_rate;
                            } else if (is_v2) {
                                lay_d = vd.layouts[layouts_v2[i].buffer_index];
                                lay_d.stride = (NSUInteger)layouts_v2[i].stride;
                                lay_d.stepFunction = (MTLVertexStepFunction)(NSUInteger)layouts_v2[i].step_function;
                                lay_d.stepRate = (NSUInteger)layouts_v2[i].step_rate;
                            } else {
                                vd.layouts[layouts_v1[i].buffer_index].stride = (NSUInteger)layouts_v1[i].stride;
                            }
                        }
                        desc.vertexDescriptor = vd;
                    }
                }
                if (ready) {
                    for (uint32_t i = 0; i < color_count; ++i) {
                        ca = desc.colorAttachments[i];
                        ca.pixelFormat = (MTLPixelFormat)(NSUInteger)colors[i].pixel_format;
                        ca.writeMask = (MTLColorWriteMask)(NSUInteger)colors[i].write_mask;
                        uint8_t be = colors[i].blend_enable;
                        if (is_v2 && be == 2u) {
                            ca.blendingState = MTL4BlendStateUnspecialized;
                        } else if (be != 0u) {
                            ca.blendingState = MTL4BlendStateEnabled;
                            ca.rgbBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].rgb_op;
                            ca.alphaBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].alpha_op;
                            ca.sourceRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_rgb;
                            ca.destinationRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_rgb;
                            ca.sourceAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_alpha;
                            ca.destinationAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_alpha;
                        } else {
                            ca.blendingState = MTL4BlendStateDisabled;
                        }
                    }

                    desc.inputPrimitiveTopology = (MTLPrimitiveTopologyClass)(NSUInteger)opts->topology_class;
                    desc.rasterSampleCount = (NSUInteger)(opts->sample_count > 0 ? opts->sample_count : 1);
                    desc.alphaToCoverageState = (MTL4AlphaToCoverageState)(NSInteger)opts->alpha_to_coverage;
                    desc.alphaToOneState = (MTL4AlphaToOneState)(NSInteger)opts->alpha_to_one;
                    desc.rasterizationEnabled = opts->rasterization_enabled != 0;
                    desc.maxVertexAmplificationCount = (NSUInteger)(opts->max_vertex_amp > 0 ? opts->max_vertex_amp : 1);
                    desc.colorAttachmentMappingState = (MTL4LogicalToPhysicalColorAttachmentMappingState)(NSInteger)opts->color_mapping_state;
                    desc.supportIndirectCommandBuffers = (MTL4IndirectCommandBufferSupportState)(NSInteger)opts->support_icb;
                    desc.supportVertexBinaryLinking = opts->support_vs_binary_link != 0;
                    desc.supportFragmentBinaryLinking = opts->support_fs_binary_link != 0;
                    aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : vs_lib.device, label);

                    if (compiler != nil) {
                        if (archive != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            if (task_opts == nil) {
                                aspf_write_err_cstr(err, err_cap, "MTL4CompilerTaskOptions allocation failed");
                                ready = NO;
                            } else {
                                task_opts.lookupArchives = @[archive];
                            }
                        }
                        if (ready) {
                            pso = [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                        }
                    } else {
                        pso = [archive newRenderPipelineStateWithDescriptor:desc error:&ns_err];
                    }
                    if (ready && pso == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newRenderPipelineStateWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newRenderPipelineStateWithDescriptor");
                pso = nil;
            }
            return aspf_wrap(pso);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_render_pso_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib_h, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    uint32_t depth_format, uint32_t topology_class, uint32_t sample_count,
    const char *label, char *err, uint32_t err_cap
) {
    (void)depth_format; // Depth pixel format is dynamic on MTL4RenderPassDescriptor in Metal 4.
    aspf_mtl4_render_pso_opts_t opts;
    memset(&opts, 0, sizeof(opts));
    opts.topology_class = topology_class;
    opts.sample_count = sample_count > 0 ? sample_count : 1;
    opts.rasterization_enabled = 1;
    opts.max_vertex_amp = 1;
    return aspf_mtl4_render_pso_impl(
        compiler_opt, archive_opt, serializer_opt,
        vs_lib_h, vs_name, fs_lib_opt, fs_name_opt,
        attrs, attr_count, layouts, NULL, NULL, layout_count,
        colors, color_count, &opts, NO, label, err, err_cap
    );
}

aspf_mtl_t aspf_mtl4_render_pso_new_v2(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib_h, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_v2_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
) {
    return aspf_mtl4_render_pso_impl(
        compiler_opt, archive_opt, serializer_opt,
        vs_lib_h, vs_name, fs_lib_opt, fs_name_opt,
        attrs, attr_count, NULL, layouts, NULL, layout_count,
        colors, color_count, opts, YES, label, err, err_cap
    );
}

aspf_mtl_t aspf_mtl4_render_pso_new_v3(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib_h, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_v3_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
) {
    return aspf_mtl4_render_pso_impl(
        compiler_opt, archive_opt, serializer_opt,
        vs_lib_h, vs_name, fs_lib_opt, fs_name_opt,
        attrs, attr_count, NULL, NULL, layouts, layout_count,
        colors, color_count, opts, YES, label, err, err_cap
    );
}

static aspf_mtl_t aspf_mtl4_compute_pso_impl(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t lib_h, const char *fn_name,
    const aspf_mtl4_compute_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if (!aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(archive_opt) ||
            !aspf_handle_opt_valid(serializer_opt) ||
            (compiler == nil && archive == nil) || lib == nil || !aspf_cstr_nonempty(fn_name) || opts == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid compute PSO arguments (need compiler/archive and function)");
            return 0;
        }
        if (opts->persistent_kernel != 0 && opts->forward_progress == 1) {
            aspf_write_err_cstr(err, err_cap, "optimizeForPersistentKernel cannot be combined with forwardProgressUsage=Weak");
            return 0;
        }
        if (opts->support_icb > 1u) {
            aspf_write_err_cstr(err, err_cap, "invalid compute PSO support_icb (> 1)");
            return 0;
        }
        BOOL has_req_tg = (opts->req_tg_x != 0 || opts->req_tg_y != 0 || opts->req_tg_z != 0);
        if (has_req_tg && (opts->req_tg_x == 0 || opts->req_tg_y == 0 || opts->req_tg_z == 0)) {
            aspf_write_err_cstr(err, err_cap, "requiredThreadsPerThreadgroup dimensions must all be zero or all non-zero");
            return 0;
        }
        @autoreleasepool {
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return 0;
            }
            NSString *fn_ns = aspf_nsstr_opt(fn_name);
            if (fn_ns == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 compute function name");
                return 0;
            }
            MTL4ComputePipelineDescriptor *desc = nil;
            MTL4LibraryFunctionDescriptor *fn = nil;
            MTL4CompilerTaskOptions *task_opts = nil;
            NSError *ns_err = nil;
            id<MTLComputePipelineState> pso = nil;
            BOOL ready = YES;
            @try {
                desc = [MTL4ComputePipelineDescriptor new];
                fn = [MTL4LibraryFunctionDescriptor new];
                if (desc == nil || fn == nil) {
                    aspf_write_err_cstr(err, err_cap, "compute PSO descriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    fn.library = lib;
                    fn.name = fn_ns;
                    desc.computeFunctionDescriptor = fn;
                    if (opts->max_total_threads_per_tg > 0) {
                        desc.maxTotalThreadsPerThreadgroup = (NSUInteger)opts->max_total_threads_per_tg;
                    }
                    if (has_req_tg) {
                        desc.requiredThreadsPerThreadgroup = MTLSizeMake(
                            (NSUInteger)opts->req_tg_x, (NSUInteger)opts->req_tg_y, (NSUInteger)opts->req_tg_z);
                    }
                    desc.threadGroupSizeIsMultipleOfThreadExecutionWidth = opts->tg_size_mult_exec_width != 0;
                    desc.supportBinaryLinking = opts->support_binary_link != 0;
                    desc.supportIndirectCommandBuffers = (MTL4IndirectCommandBufferSupportState)(NSInteger)opts->support_icb;
                    aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : lib.device, label);

                    if (opts->forward_progress >= 0) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if (![desc respondsToSelector:@selector(setForwardProgressUsage:)]) {
                                aspf_write_err_cstr(err, err_cap, "setForwardProgressUsage: unavailable on this OS");
                                ready = NO;
                            } else {
                                desc.forwardProgressUsage = (MTLForwardProgressUsage)(NSInteger)opts->forward_progress;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            aspf_write_err_cstr(err, err_cap, "forwardProgressUsage requires macOS 27.0 / iOS 27.0 or later");
                            ready = NO;
                        }
                    }
                }
                if (ready && opts->contention_relief >= 0) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        if (![desc respondsToSelector:@selector(setContentionRelief:)]) {
                            aspf_write_err_cstr(err, err_cap, "setContentionRelief: unavailable on this OS");
                            ready = NO;
                        } else {
                            desc.contentionRelief = (MTLContentionRelief)(NSInteger)opts->contention_relief;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "contentionRelief requires macOS 27.0 / iOS 27.0 or later");
                        ready = NO;
                    }
                }
                if (ready && opts->persistent_kernel != 0) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        if (![desc respondsToSelector:@selector(setOptimizeForPersistentKernel:)]) {
                            aspf_write_err_cstr(err, err_cap, "setOptimizeForPersistentKernel: unavailable on this OS");
                            ready = NO;
                        } else {
                            desc.optimizeForPersistentKernel = YES;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "optimizeForPersistentKernel requires macOS 27.0 / iOS 27.0 or later");
                        ready = NO;
                    }
                }
                if (ready) {
                    if (compiler != nil) {
                        if (archive != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            if (task_opts == nil) {
                                aspf_write_err_cstr(err, err_cap, "MTL4CompilerTaskOptions allocation failed");
                                ready = NO;
                            } else {
                                task_opts.lookupArchives = @[archive];
                            }
                        }
                        if (ready) {
                            pso = [compiler newComputePipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                        }
                    } else {
                        pso = [archive newComputePipelineStateWithDescriptor:desc error:&ns_err];
                    }
                    if (ready && pso == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newComputePipelineStateWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newComputePipelineStateWithDescriptor");
                pso = nil;
            }
            return aspf_wrap(pso);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_compute_pso_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t lib_h, const char *fn_name,
    int32_t contention_relief, int32_t forward_progress, int32_t persistent_kernel,
    const char *label, char *err, uint32_t err_cap
) {
    aspf_mtl4_compute_pso_opts_t opts;
    memset(&opts, 0, sizeof(opts));
    opts.contention_relief = contention_relief;
    opts.forward_progress = forward_progress;
    opts.persistent_kernel = persistent_kernel;
    return aspf_mtl4_compute_pso_impl(
        compiler_opt, archive_opt, serializer_opt, lib_h, fn_name, &opts, label, err, err_cap
    );
}

aspf_mtl_t aspf_mtl4_compute_pso_new_v2(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t lib_h, const char *fn_name,
    const aspf_mtl4_compute_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
) {
    return aspf_mtl4_compute_pso_impl(
        compiler_opt, archive_opt, serializer_opt, lib_h, fn_name, opts, label, err, err_cap
    );
}

uint64_t aspf_mtl_compute_pso_max_threads_per_tg(aspf_mtl_t pso_h) {
    id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
    return pso != nil ? (uint64_t)[pso maxTotalThreadsPerThreadgroup] : 0;
}

uint64_t aspf_mtl_compute_pso_thread_execution_width(aspf_mtl_t pso_h) {
    id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
    return pso != nil ? (uint64_t)[pso threadExecutionWidth] : 0;
}

uint64_t aspf_mtl_compute_pso_static_tg_mem_len(aspf_mtl_t pso_h) {
    id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
    return pso != nil ? (uint64_t)[pso staticThreadgroupMemoryLength] : 0;
}

aspf_mtl_t aspf_mtl4_render_enc_begin(aspf_mtl_t cb_h, const aspf_mtl4_rp_color_t *colors, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb == nil || (count > 0 && colors == NULL) || count > 8u) {
            return 0;
        }
        @autoreleasepool {
            MTL4RenderPassDescriptor *pass = nil;
            MTLRenderPassColorAttachmentDescriptor *ca = nil;
            id<MTL4RenderCommandEncoder> enc = nil;
            @try {
                pass = [MTL4RenderPassDescriptor new];
                if (pass != nil) {
                    for (uint32_t i = 0; i < count; ++i) {
                        ca = pass.colorAttachments[i];
                        ca.texture = (id<MTLTexture>)aspf_unwrap(colors[i].texture);
                        ca.loadAction = (MTLLoadAction)(NSUInteger)colors[i].load_action;
                        ca.storeAction = (MTLStoreAction)(NSUInteger)colors[i].store_action;
                        ca.level = (NSUInteger)colors[i].level;
                        ca.slice = (NSUInteger)colors[i].slice;
                        ca.clearColor = MTLClearColorMake(colors[i].clear_r, colors[i].clear_g, colors[i].clear_b, colors[i].clear_a);
                    }
                    enc = [cb renderCommandEncoderWithDescriptor:pass];
                }
            } @catch (NSException *ex) {
                (void)ex;
                enc = nil;
            }
            return aspf_wrap(enc);
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

void aspf_mtl4_render_enc_set_pso(aspf_mtl_t enc_h, aspf_mtl_t pso_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(pso_h);
        if (enc != nil && pso != nil) {
            [enc setRenderPipelineState:pso];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_arg_table(aspf_mtl_t enc_h, aspf_mtl_t tbl_h, uint32_t stages) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (enc != nil) {
            [enc setArgumentTable:tbl atStages:(MTLRenderStages)(NSUInteger)stages];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_viewport(aspf_mtl_t enc_h, double x, double y, double w, double h, double znear, double zfar) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            MTLViewport vp = { x, y, w, h, znear, zfar };
            [enc setViewport:vp];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_scissor(aspf_mtl_t enc_h, uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            MTLScissorRect sr = { (NSUInteger)x, (NSUInteger)y, (NSUInteger)w, (NSUInteger)h };
            [enc setScissorRect:sr];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_cull_winding(aspf_mtl_t enc_h, uint32_t cull_mode, uint32_t winding) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setCullMode:(MTLCullMode)(NSUInteger)cull_mode];
            [enc setFrontFacingWinding:(MTLWinding)(NSUInteger)winding];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_draw(aspf_mtl_t enc_h, uint32_t prim_type, uint32_t vstart, uint32_t vcount) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                    vertexStart:(NSUInteger)vstart
                    vertexCount:(NSUInteger)vcount];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_draw_indexed(aspf_mtl_t enc_h, uint32_t prim_type, uint32_t idx_count, uint32_t idx_type, uint64_t idx_gpu_addr, uint64_t idx_len) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawIndexedPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                            indexCount:(NSUInteger)idx_count
                             indexType:(MTLIndexType)(NSUInteger)idx_type
                           indexBuffer:idx_gpu_addr
                     indexBufferLength:(NSUInteger)idx_len];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_end(aspf_mtl_t enc_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc endEncoding];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_barrier_after_queue_stages(aspf_mtl_t enc_h, uint64_t after_stages, uint64_t before_stages, uint32_t visibility) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc barrierAfterQueueStages:(MTLStages)(NSUInteger)after_stages
                            beforeStages:(MTLStages)(NSUInteger)before_stages
                       visibilityOptions:(MTL4VisibilityOptions)(NSUInteger)visibility];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_barrier_after_stages(aspf_mtl_t enc_h, uint64_t after_stages, uint64_t before_queue_stages, uint32_t visibility) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc barrierAfterStages:(MTLStages)(NSUInteger)after_stages
                  beforeQueueStages:(MTLStages)(NSUInteger)before_queue_stages
                  visibilityOptions:(MTL4VisibilityOptions)(NSUInteger)visibility];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_barrier_after_encoder_stages(aspf_mtl_t enc_h, uint64_t after_stages, uint64_t before_stages, uint32_t visibility) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc barrierAfterEncoderStages:(MTLStages)(NSUInteger)after_stages
                       beforeEncoderStages:(MTLStages)(NSUInteger)before_stages
                         visibilityOptions:(MTL4VisibilityOptions)(NSUInteger)visibility];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_update_fence(aspf_mtl_t enc_h, aspf_mtl_t fence_h, uint64_t after_stages) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(fence_h);
        if (enc != nil && fence != nil) {
            [enc updateFence:fence afterEncoderStages:(MTLStages)(NSUInteger)after_stages];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_wait_fence(aspf_mtl_t enc_h, aspf_mtl_t fence_h, uint64_t before_stages) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(fence_h);
        if (enc != nil && fence != nil) {
            [enc waitForFence:fence beforeEncoderStages:(MTLStages)(NSUInteger)before_stages];
        }
    ASPF_MTL_AVAIL_POP }
}

aspf_mtl_t aspf_mtl4_compute_enc_begin(aspf_mtl_t cb_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb == nil) {
            return 0;
        }
        @autoreleasepool {
            id<MTL4ComputeCommandEncoder> enc = nil;
            @try {
                enc = [cb computeCommandEncoder];
            } @catch (NSException *ex) {
                (void)ex;
                enc = nil;
            }
            return aspf_wrap(enc);
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

void aspf_mtl4_compute_enc_set_pso(aspf_mtl_t enc_h, aspf_mtl_t pso_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
        if (enc != nil && pso != nil) {
            [enc setComputePipelineState:pso];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_compute_enc_set_arg_table(aspf_mtl_t enc_h, aspf_mtl_t tbl_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (enc != nil) {
            [enc setArgumentTable:tbl];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_compute_enc_set_tg_mem(aspf_mtl_t enc_h, uint32_t len, uint32_t idx) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setThreadgroupMemoryLength:(NSUInteger)len atIndex:(NSUInteger)idx];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_compute_enc_dispatch(aspf_mtl_t enc_h, uint32_t gx, uint32_t gy, uint32_t gz, uint32_t tx, uint32_t ty, uint32_t tz) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)gx, (NSUInteger)gy, (NSUInteger)gz)
                threadsPerThreadgroup:MTLSizeMake((NSUInteger)tx, (NSUInteger)ty, (NSUInteger)tz)];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_compute_enc_dispatch_threads(aspf_mtl_t enc_h, uint32_t gx, uint32_t gy, uint32_t gz, uint32_t tx, uint32_t ty, uint32_t tz) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc dispatchThreads:MTLSizeMake((NSUInteger)gx, (NSUInteger)gy, (NSUInteger)gz)
           threadsPerThreadgroup:MTLSizeMake((NSUInteger)tx, (NSUInteger)ty, (NSUInteger)tz)];
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// CAMetalLayer & MTLCaptureManager
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_layer_new(void) {
    @autoreleasepool {
        return aspf_wrap([CAMetalLayer layer]);
    }
}

int32_t aspf_mtl_layer_attach_view(aspf_mtl_t layer_h, aspf_mtl_t view_h) {
    if (layer_h == 0 || view_h == 0) {
        return -1;
    }
#if TARGET_OS_OSX
    @autoreleasepool {
        CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
        id view = aspf_unwrap(view_h);
        SEL set_layer = @selector(setLayer:);
        SEL set_wants = @selector(setWantsLayer:);
        if (![view respondsToSelector:set_layer] || ![view respondsToSelector:set_wants]) {
            return -1;
        }
        ((void (*)(id, SEL, id))objc_msgSend)(view, set_layer, layer);
        ((void (*)(id, SEL, BOOL))objc_msgSend)(view, set_wants, YES);
        return 0;
    }
#else
    return -1;
#endif
}

int32_t aspf_mtl_layer_configure(
    aspf_mtl_t layer_h, aspf_mtl_t dev_h, uint32_t pixel_format,
    double width, double height, int32_t framebuffer_only,
    uint32_t max_drawables, int32_t display_sync
) {
    CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
    if (layer == nil || !isfinite(width) || !isfinite(height) || width < 0.0 || height < 0.0) {
        return -1;
    }
    if (max_drawables != 0 && max_drawables != 2 && max_drawables != 3) {
        return -1;
    }
    @autoreleasepool {
        int32_t rc = -1;
        @try {
            if (dev_h != 0) {
                layer.device = (id<MTLDevice>)aspf_unwrap(dev_h);
            }
            if (pixel_format != 0) {
                layer.pixelFormat = (MTLPixelFormat)(NSUInteger)pixel_format;
            }
            if (width > 0.0 && height > 0.0) {
                layer.drawableSize = CGSizeMake((CGFloat)width, (CGFloat)height);
            }
            layer.framebufferOnly = framebuffer_only != 0;
            if (max_drawables == 2 || max_drawables == 3) {
                layer.maximumDrawableCount = (NSUInteger)max_drawables;
            }
#if TARGET_OS_OSX
            if (display_sync >= 0) {
                layer.displaySyncEnabled = display_sync != 0;
            }
#else
            (void)display_sync;
#endif
            rc = 0;
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    }
}

aspf_mtl_t aspf_mtl_layer_next_drawable(aspf_mtl_t layer_h) {
    CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
    if (layer == nil) {
        return 0;
    }
    @autoreleasepool {
        return aspf_wrap([layer nextDrawable]);
    }
}

aspf_mtl_t aspf_mtl_layer_residency_set(aspf_mtl_t layer_h) {
    CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
    if (layer == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @autoreleasepool {
            if (ASPF_RESPONDS(layer, residencySet)) {
                return aspf_wrap(layer.residencySet);
            }
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

aspf_mtl_t aspf_mtl_drawable_texture(aspf_mtl_t drawable_h) {
    id<CAMetalDrawable> drawable = (id<CAMetalDrawable>)aspf_unwrap(drawable_h);
    if (drawable == nil) {
        return 0;
    }
    @autoreleasepool {
        return aspf_wrap([drawable texture]);
    }
}

void aspf_mtl_drawable_present(aspf_mtl_t drawable_h) {
    id<MTLDrawable> drawable = (id<MTLDrawable>)aspf_unwrap(drawable_h);
    if (drawable != nil) {
        AspfQueueAsyncState *st = (AspfQueueAsyncState *)objc_getAssociatedObject(drawable, &kAspfDrawableQueueKey);
        if (st != nil) {
            objc_setAssociatedObject(drawable, &kAspfDrawableQueueKey, nil, OBJC_ASSOCIATION_RETAIN);
            if (atomic_load_explicit(&st->pending, memory_order_acquire) != 0u) {
                atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
                dispatch_async(st->dq, ^{
                    @autoreleasepool {
                        [drawable present];
                    }
                    atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
                });
                return;
            }
        }
        [drawable present];
    }
}

// ---------------------------------------------------------------------------
// Dedicated 3-slot staging-mailbox present thread (sync_interval == 0)
// ---------------------------------------------------------------------------
// Keeps `CAMetalLayer.nextDrawable`, `waitForDrawable:`, and `signalDrawable:`
// completely off the app's Direct MTL4CommandQueue and render thread so macOS
// compositor backpressure cannot stall subsequent GPU frames.
#define ASPF_PMB_SLOTS 3u
#define ASPF_PMB_RING  6u

@interface AspfPresentMailbox : NSObject {
@public
    id<MTLDevice> dev;
    id pq; // id<MTL4CommandQueue>
    id<MTLSharedEvent> pq_ev;
    uint64_t pq_ticket;
    id<MTLTexture> staging[ASPF_PMB_SLOTS];
    id res_set; // id<MTLResidencySet>
    uint32_t st_w;
    uint32_t st_h;
    uint32_t st_fmt;
    _Atomic uint64_t slot_pq_val[ASPF_PMB_SLOTS];
    id<MTLSharedEvent> slot_q_ev[ASPF_PMB_SLOTS];
    uint64_t slot_q_val[ASPF_PMB_SLOTS];
    id ring_alloc[ASPF_PMB_RING]; // id<MTL4CommandAllocator>
    id ring_cb[ASPF_PMB_RING];    // id<MTL4CommandBuffer>
    id ring_tbl[ASPF_PMB_RING];   // id<MTL4ArgumentTable>
    uint64_t ring_ticket[ASPF_PMB_RING];
    uint32_t ring_cursor;
    pthread_t thread;
    BOOL thread_started;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    pthread_cond_t drain_cv;
    BOOL has_job;
    BOOL busy;
    BOOL shutdown;
    uint32_t job_slot;
    id<MTLEvent> job_src_ev;
    uint64_t job_src_val;
    CAMetalLayer *job_layer;
    id job_layer_res;
    id<MTLRenderPipelineState> job_pso;
    uint32_t job_pso_fmt;
    double job_ox;
    double job_oy;
    double job_vw;
    double job_vh;
}
@end

@implementation AspfPresentMailbox
- (instancetype)init {
    self = [super init];
    if (self != nil) {
        pthread_mutex_init(&mu, NULL);
        pthread_cond_init(&cv, NULL);
        pthread_cond_init(&drain_cv, NULL);
        for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
            atomic_init(&slot_pq_val[i], 0u);
        }
    }
    return self;
}
- (void)dealloc {
    pthread_cond_destroy(&drain_cv);
    pthread_cond_destroy(&cv);
    pthread_mutex_destroy(&mu);
}
@end

static void *aspf_pmb_worker_main(void *arg) {
    AspfPresentMailbox *mb = (AspfPresentMailbox *)CFBridgingRelease(arg);
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
    pthread_setname_np("d3d12-present");
    if (!aspf_has_mtl26()) {
        return NULL;
    }
    ASPF_MTL_AVAIL_PUSH
    id<MTL4CommandQueue> pq = (id<MTL4CommandQueue>)mb->pq;
    id<MTLSharedEvent> pq_ev = mb->pq_ev;
    id<MTLDevice> dev = mb->dev;
    for (;;) {
        uint32_t slot = 0u;
        id<MTLEvent> src_ev = nil;
        uint64_t src_val = 0u;
        CAMetalLayer *layer = nil;
        id<MTLResidencySet> layer_res = nil;
        id<MTLRenderPipelineState> pso = nil;
        uint32_t pso_fmt = 0u;
        double ox = 0.0, oy = 0.0, vw = 0.0, vh = 0.0;
        id<MTLTexture> st_tex = nil;
        pthread_mutex_lock(&mb->mu);
        while (!mb->has_job && !mb->shutdown) {
            pthread_cond_wait(&mb->cv, &mb->mu);
        }
        if (mb->shutdown || !mb->has_job) {
            if (mb->has_job) {
                uint32_t drop_s = mb->job_slot;
                mb->has_job = NO;
                mb->job_src_ev = nil;
                mb->job_layer = nil;
                mb->job_layer_res = nil;
                mb->job_pso = nil;
                atomic_store_explicit(&mb->slot_pq_val[drop_s], 0u, memory_order_release);
            }
            pthread_cond_broadcast(&mb->drain_cv);
            pthread_mutex_unlock(&mb->mu);
            break;
        }
        slot = mb->job_slot;
        src_ev = mb->job_src_ev; mb->job_src_ev = nil;
        src_val = mb->job_src_val;
        layer = mb->job_layer; mb->job_layer = nil;
        layer_res = (id<MTLResidencySet>)mb->job_layer_res; mb->job_layer_res = nil;
        pso = mb->job_pso; mb->job_pso = nil;
        pso_fmt = mb->job_pso_fmt;
        ox = mb->job_ox; oy = mb->job_oy; vw = mb->job_vw; vh = mb->job_vh;
        st_tex = mb->staging[slot];
        mb->has_job = NO;
        mb->busy = YES;
        pthread_mutex_unlock(&mb->mu);

        BOOL submitted = NO;
        @autoreleasepool {
            id<CAMetalDrawable> dr = layer != nil ? [layer nextDrawable] : nil;
            id<MTLTexture> dr_tex = dr != nil ? [dr texture] : nil;
            if (dr == nil || dr_tex == nil || st_tex == nil) {
                if (aspf_mtl_enc_stats_enabled()) {
                    atomic_fetch_add_explicit(&g_stat_mb_nil_dr, 1u, memory_order_relaxed);
                }
            } else {
                uint32_t r = mb->ring_cursor % ASPF_PMB_RING;
                mb->ring_cursor = r + 1u;
                uint64_t rtk = mb->ring_ticket[r];
                if (rtk != 0u && [pq_ev signaledValue] < rtk) {
                    (void)[pq_ev waitUntilSignaledValue:rtk timeoutMS:100u];
                }
                BOOL slot_ready = (rtk == 0u || [pq_ev signaledValue] >= rtk);
                id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)mb->ring_alloc[r];
                id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)mb->ring_cb[r];
                if (slot_ready) {
                    if (alloc == nil) {
                        alloc = [dev newCommandAllocator];
                        mb->ring_alloc[r] = alloc;
                    }
                    if (cb == nil) {
                        cb = [dev newCommandBuffer];
                        mb->ring_cb[r] = cb;
                    }
                }
                if (slot_ready && alloc != nil && cb != nil) {
                    BOOL can_copy = !dr_tex.framebufferOnly
                        && dr_tex.pixelFormat == st_tex.pixelFormat
                        && dr_tex.width == st_tex.width
                        && dr_tex.height == st_tex.height;
                    BOOL can_rp = (pso != nil && (uint32_t)dr_tex.pixelFormat == pso_fmt);
                    if (!can_copy && !can_rp) {
                        if (aspf_mtl_enc_stats_enabled()) {
                            atomic_fetch_add_explicit(&g_stat_mb_fmt_skip, 1u, memory_order_relaxed);
                        }
                    } else {
                        @try {
                            [alloc reset];
                            [cb beginCommandBufferWithAllocator:alloc];
                            if (layer_res != nil) {
                                [cb useResidencySet:layer_res];
                            }
                            if (can_copy) {
                                id<MTL4ComputeCommandEncoder> ce = [cb computeCommandEncoder];
                                if (ce != nil) {
                                    [ce barrierAfterQueueStages:MTLStageAll
                                                   beforeStages:MTLStageBlit
                                              visibilityOptions:MTL4VisibilityOptionDevice];
                                    [ce copyFromTexture:st_tex toTexture:dr_tex];
                                    [ce endEncoding];
                                    submitted = YES;
                                    if (aspf_mtl_enc_stats_enabled()) {
                                        atomic_fetch_add_explicit(&g_stat_mb_blit_copy, 1u, memory_order_relaxed);
                                    }
                                }
                            } else {
                                id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)mb->ring_tbl[r];
                                if (tbl == nil) {
                                    MTL4ArgumentTableDescriptor *td = [MTL4ArgumentTableDescriptor new];
                                    td.maxBufferBindCount = 0;
                                    td.maxTextureBindCount = 1;
                                    td.maxSamplerStateBindCount = 0;
                                    td.initializeBindings = YES;
                                    NSError *terr = nil;
                                    tbl = [dev newArgumentTableWithDescriptor:td error:&terr];
                                    mb->ring_tbl[r] = tbl;
                                }
                                if (tbl != nil) {
                                    [tbl setTexture:st_tex.gpuResourceID atIndex:0];
                                    MTL4RenderPassDescriptor *pass = [MTL4RenderPassDescriptor new];
                                    MTLRenderPassColorAttachmentDescriptor *ca = pass.colorAttachments[0];
                                    ca.texture = dr_tex;
                                    ca.loadAction = MTLLoadActionClear;
                                    ca.storeAction = MTLStoreActionStore;
                                    ca.clearColor = MTLClearColorMake(0.0, 0.0, 0.0, 1.0);
                                    id<MTL4RenderCommandEncoder> re = [cb renderCommandEncoderWithDescriptor:pass];
                                    if (re != nil) {
                                        [re barrierAfterQueueStages:MTLStageAll
                                                       beforeStages:MTLStageFragment
                                                  visibilityOptions:MTL4VisibilityOptionDevice];
                                        [re setRenderPipelineState:pso];
                                        [re setCullMode:MTLCullModeNone];
                                        [re setFrontFacingWinding:MTLWindingClockwise];
                                        MTLViewport mvp = { ox, oy, vw, vh, 0.0, 1.0 };
                                        [re setViewport:mvp];
                                        NSUInteger dw = dr_tex.width > 0 ? dr_tex.width : 1;
                                        NSUInteger dh = dr_tex.height > 0 ? dr_tex.height : 1;
                                        NSUInteger sx = ox > 0.0 ? (NSUInteger)ox : 0;
                                        NSUInteger sy = oy > 0.0 ? (NSUInteger)oy : 0;
                                        if (sx >= dw) sx = dw - 1;
                                        if (sy >= dh) sy = dh - 1;
                                        NSUInteger sw = vw >= 1.0 ? (NSUInteger)vw : 1;
                                        NSUInteger sh = vh >= 1.0 ? (NSUInteger)vh : 1;
                                        if (sw > dw - sx) sw = dw - sx;
                                        if (sh > dh - sy) sh = dh - sy;
                                        MTLScissorRect sr = { sx, sy, sw, sh };
                                        [re setScissorRect:sr];
                                        [re setArgumentTable:tbl atStages:MTLRenderStageFragment];
                                        [re drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
                                        [re endEncoding];
                                        submitted = YES;
                                        if (aspf_mtl_enc_stats_enabled()) {
                                            atomic_fetch_add_explicit(&g_stat_mb_blit_rp, 1u, memory_order_relaxed);
                                        }
                                    }
                                }
                            }
                            [cb endCommandBuffer];
                            if (submitted) {
                                if (src_ev != nil) {
                                    [pq waitForEvent:src_ev value:src_val];
                                }
                                [pq waitForDrawable:dr];
                                __unsafe_unretained id<MTL4CommandBuffer> cbs[1] = { cb };
                                [pq commit:cbs count:1];
                                [pq signalDrawable:dr];
                                uint64_t tk = ++mb->pq_ticket;
                                [pq signalEvent:pq_ev value:tk];
                                mb->ring_ticket[r] = tk;
                                atomic_store_explicit(&mb->slot_pq_val[slot], tk, memory_order_release);
                                [dr present];
                                if (aspf_mtl_enc_stats_enabled()) {
                                    atomic_fetch_add_explicit(&g_stat_mb_ok, 1u, memory_order_relaxed);
                                }
                            }
                        } @catch (NSException *ex) {
                            NSLog(@"d3d12-present mailbox commit failed: %@", ex);
                            submitted = NO;
                        }
                    }
                }
            }
        }
        if (!submitted) {
            atomic_store_explicit(&mb->slot_pq_val[slot], 0u, memory_order_release);
        }
        pthread_mutex_lock(&mb->mu);
        mb->busy = NO;
        pthread_cond_broadcast(&mb->drain_cv);
        pthread_mutex_unlock(&mb->mu);
    }
    ASPF_MTL_AVAIL_POP
    return NULL;
}

aspf_mtl_t aspf_mtl4_present_mb_new(aspf_mtl_t dev_h) {
    if (!aspf_has_mtl26() || !aspf_mtl4_present_mb_enabled()) {
        return 0u;
    }
    ASPF_MTL_AVAIL_PUSH
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0u;
    }
    @autoreleasepool {
        AspfPresentMailbox *mb = [AspfPresentMailbox new];
        if (mb == nil) {
            return 0u;
        }
        MTL4CommandQueueDescriptor *qd = [MTL4CommandQueueDescriptor new];
        qd.label = @"d3d12-present-mailbox";
        NSError *qerr = nil;
        id<MTL4CommandQueue> pq = [dev newMTL4CommandQueueWithDescriptor:qd error:&qerr];
        if (pq == nil) {
            pq = [dev newMTL4CommandQueue];
        }
        id<MTLSharedEvent> pq_ev = [dev newSharedEvent];
        if (pq == nil || pq_ev == nil) {
            return 0u;
        }
        mb->dev = dev;
        mb->pq = pq;
        mb->pq_ev = pq_ev;
        void *retained = (void *)CFBridgingRetain(mb);
        if (pthread_create(&mb->thread, NULL, aspf_pmb_worker_main, retained) != 0) {
            id rel = CFBridgingRelease(retained);
            (void)rel;
            return 0u;
        }
        mb->thread_started = YES;
        return aspf_wrap(mb);
    }
    ASPF_MTL_AVAIL_POP
}

void aspf_mtl4_present_mb_drain(aspf_mtl_t mb_h, int32_t destroy) {
    AspfPresentMailbox *mb = (AspfPresentMailbox *)aspf_unwrap(mb_h);
    if (mb == nil) {
        return;
    }
    pthread_mutex_lock(&mb->mu);
    if (destroy != 0) {
        mb->shutdown = YES;
        if (mb->has_job) {
            uint32_t drop_s = mb->job_slot;
            mb->has_job = NO;
            mb->job_src_ev = nil;
            mb->job_layer = nil;
            mb->job_layer_res = nil;
            mb->job_pso = nil;
            atomic_store_explicit(&mb->slot_pq_val[drop_s], 0u, memory_order_release);
        }
        pthread_cond_broadcast(&mb->cv);
        while (mb->busy) {
            pthread_cond_wait(&mb->drain_cv, &mb->mu);
        }
    } else {
        while (mb->has_job || mb->busy) {
            pthread_cond_wait(&mb->drain_cv, &mb->mu);
        }
    }
    pthread_mutex_unlock(&mb->mu);
    if (destroy != 0) {
        if (mb->thread_started) {
            pthread_join(mb->thread, NULL);
            mb->thread_started = NO;
        }
        if (mb->pq_ev != nil && mb->pq_ticket > 0u) {
            (void)[mb->pq_ev waitUntilSignaledValue:mb->pq_ticket timeoutMS:100u];
        }
        if (aspf_has_mtl26() && mb->res_set != nil) { ASPF_MTL_AVAIL_PUSH
            if (mb->pq != nil) {
                [(id<MTL4CommandQueue>)mb->pq removeResidencySet:(id<MTLResidencySet>)mb->res_set];
            }
            [(id<MTLResidencySet>)mb->res_set endResidency];
            mb->res_set = nil;
        ASPF_MTL_AVAIL_POP }
        for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
            mb->staging[i] = nil;
            mb->slot_q_ev[i] = nil;
        }
        for (uint32_t i = 0u; i < ASPF_PMB_RING; ++i) {
            mb->ring_alloc[i] = nil;
            mb->ring_cb[i] = nil;
            mb->ring_tbl[i] = nil;
        }
    }
}

int32_t aspf_mtl4_present_mb_acquire(
    aspf_mtl_t mb_h, aspf_mtl_t dev_h, uint32_t width, uint32_t height, uint32_t mtl_fmt,
    uint32_t *out_slot, aspf_mtl_t *out_tex, aspf_mtl_t *out_res_set
) {
    if (!aspf_has_mtl26() || out_slot == NULL || out_tex == NULL || out_res_set == NULL || width == 0u || height == 0u) {
        return -1;
    }
    *out_slot = 0u;
    *out_tex = 0u;
    *out_res_set = 0u;
    AspfPresentMailbox *mb = (AspfPresentMailbox *)aspf_unwrap(mb_h);
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (mb == nil || dev == nil) {
        return -1;
    }
    ASPF_MTL_AVAIL_PUSH
    @autoreleasepool {
        if (mb->st_w != width || mb->st_h != height || mb->st_fmt != mtl_fmt || mb->res_set == nil) {
            aspf_mtl4_present_mb_drain(mb_h, 0);
            if (mb->pq_ev != nil && mb->pq_ticket > 0u) {
                (void)[mb->pq_ev waitUntilSignaledValue:mb->pq_ticket timeoutMS:100u];
                if ([mb->pq_ev signaledValue] < mb->pq_ticket) {
                    return 0;
                }
            }
            for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
                if (mb->slot_q_ev[i] != nil && [mb->slot_q_ev[i] signaledValue] < mb->slot_q_val[i]) {
                    (void)[mb->slot_q_ev[i] waitUntilSignaledValue:mb->slot_q_val[i] timeoutMS:100u];
                }
            }
            MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:(MTLPixelFormat)mtl_fmt
                                                                                          width:(NSUInteger)width
                                                                                         height:(NSUInteger)height
                                                                                      mipmapped:NO];
            td.storageMode = MTLStorageModePrivate;
            td.hazardTrackingMode = MTLHazardTrackingModeUntracked;
            td.usage = MTLTextureUsageShaderRead;
            id<MTLTexture> next_st[ASPF_PMB_SLOTS];
            for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
                next_st[i] = [dev newTextureWithDescriptor:td];
                if (next_st[i] == nil) {
                    return -1;
                }
                next_st[i].label = @"d3d12-present-mb-staging";
            }
            MTLResidencySetDescriptor *rd = [MTLResidencySetDescriptor new];
            rd.initialCapacity = ASPF_PMB_SLOTS;
            rd.label = @"d3d12-present-mb-res";
            NSError *rerr = nil;
            id<MTLResidencySet> rset = [dev newResidencySetWithDescriptor:rd error:&rerr];
            if (rset == nil) {
                return -1;
            }
            for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
                [rset addAllocation:next_st[i]];
            }
            [rset commit];
            [rset requestResidency];
            if (mb->res_set != nil) {
                [(id<MTL4CommandQueue>)mb->pq removeResidencySet:(id<MTLResidencySet>)mb->res_set];
                [(id<MTLResidencySet>)mb->res_set endResidency];
            }
            [(id<MTL4CommandQueue>)mb->pq addResidencySet:rset];
            for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
                mb->staging[i] = next_st[i];
                atomic_store_explicit(&mb->slot_pq_val[i], 0u, memory_order_release);
                mb->slot_q_ev[i] = nil;
                mb->slot_q_val[i] = 0u;
            }
            mb->res_set = rset;
            mb->st_w = width;
            mb->st_h = height;
            mb->st_fmt = mtl_fmt;
        }
        uint64_t pq_done = [mb->pq_ev signaledValue];
        for (uint32_t i = 0u; i < ASPF_PMB_SLOTS; ++i) {
            uint64_t need_pq = atomic_load_explicit(&mb->slot_pq_val[i], memory_order_acquire);
            if (need_pq == UINT64_MAX || pq_done < need_pq) {
                continue;
            }
            id<MTLSharedEvent> qev = mb->slot_q_ev[i];
            if (qev != nil && [qev signaledValue] < mb->slot_q_val[i]) {
                continue;
            }
            *out_slot = i;
            *out_tex = aspf_wrap(mb->staging[i]);
            *out_res_set = aspf_wrap(mb->res_set);
            return 1;
        }
        if (aspf_mtl_enc_stats_enabled()) {
            atomic_fetch_add_explicit(&g_stat_mb_drop, 1u, memory_order_relaxed);
        }
        return 0;
    }
    ASPF_MTL_AVAIL_POP
}

void aspf_mtl4_present_mb_submit(
    aspf_mtl_t mb_h, uint32_t slot, aspf_mtl_t src_ev_h, uint64_t src_val,
    aspf_mtl_t layer_h, aspf_mtl_t layer_res_h, aspf_mtl_t pso_h, uint32_t pso_fmt,
    double ox, double oy, double vw, double vh
) {
    AspfPresentMailbox *mb = (AspfPresentMailbox *)aspf_unwrap(mb_h);
    if (mb == nil || slot >= ASPF_PMB_SLOTS) {
        return;
    }
    id<MTLSharedEvent> src_ev = (id<MTLSharedEvent>)aspf_unwrap(src_ev_h);
    CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
    id layer_res = aspf_unwrap(layer_res_h);
    id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(pso_h);
    pthread_mutex_lock(&mb->mu);
    if (mb->shutdown) {
        pthread_mutex_unlock(&mb->mu);
        return;
    }
    if (mb->has_job) {
        uint32_t old_slot = mb->job_slot;
        if (old_slot != slot && old_slot < ASPF_PMB_SLOTS) {
            atomic_store_explicit(&mb->slot_pq_val[old_slot], 0u, memory_order_release);
        }
        if (aspf_mtl_enc_stats_enabled()) {
            atomic_fetch_add_explicit(&g_stat_mb_replaced, 1u, memory_order_relaxed);
        }
    }
    mb->slot_q_ev[slot] = src_ev;
    mb->slot_q_val[slot] = src_val;
    atomic_store_explicit(&mb->slot_pq_val[slot], UINT64_MAX, memory_order_release);
    mb->job_slot = slot;
    mb->job_src_ev = (id<MTLEvent>)src_ev;
    mb->job_src_val = src_val;
    mb->job_layer = layer;
    mb->job_layer_res = layer_res;
    mb->job_pso = pso;
    mb->job_pso_fmt = pso_fmt;
    mb->job_ox = ox;
    mb->job_oy = oy;
    mb->job_vw = vw;
    mb->job_vh = vh;
    mb->has_job = YES;
    pthread_cond_signal(&mb->cv);
    pthread_mutex_unlock(&mb->mu);
}

int32_t aspf_mtl_capture_supports_trace(void) {
    @autoreleasepool {
        MTLCaptureManager *mgr = [MTLCaptureManager sharedCaptureManager];
        return (mgr != nil && [mgr supportsDestination:MTLCaptureDestinationGPUTraceDocument]) ? 1 : 0;
    }
}

int32_t aspf_mtl_capture_start(aspf_mtl_t dev_h, const char *gputrace_path, char *err, uint32_t err_cap) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || !aspf_cstr_nonempty(gputrace_path)) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice or empty gputrace path");
        return -1;
    }
    @autoreleasepool {
        MTLCaptureManager *mgr = [MTLCaptureManager sharedCaptureManager];
        if (mgr == nil || ![mgr supportsDestination:MTLCaptureDestinationGPUTraceDocument]) {
            aspf_write_err_cstr(err, err_cap, "GPUTraceDocument capture unsupported (enable MTL_CAPTURE_ENABLED=1)");
            return -1;
        }
        NSString *ns_path = [NSString stringWithUTF8String:gputrace_path];
        if (ns_path == nil) {
            aspf_write_err_cstr(err, err_cap, "invalid UTF-8 gputrace path");
            return -1;
        }
        MTLCaptureDescriptor *desc = nil;
        NSURL *url = nil;
        NSError *ns_err = nil;
        int32_t rc = -1;
        @try {
            desc = [MTLCaptureDescriptor new];
            if (desc == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLCaptureDescriptor allocation failed");
            } else {
                url = [NSURL fileURLWithPath:ns_path];
                desc.captureObject = dev;
                desc.destination = MTLCaptureDestinationGPUTraceDocument;
                desc.outputURL = url;
                if (![mgr startCaptureWithDescriptor:desc error:&ns_err]) {
                    aspf_write_err_ns(err, err_cap, ns_err, "startCaptureWithDescriptor failed");
                } else {
                    rc = 0;
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "startCaptureWithDescriptor");
            rc = -1;
        }
        return rc;
    }
}

void aspf_mtl_capture_stop(void) {
    @autoreleasepool {
        MTLCaptureManager *mgr = [MTLCaptureManager sharedCaptureManager];
        if (mgr != nil && [mgr isCapturing]) {
            [mgr stopCapture];
        }
    }
}

int32_t aspf_mtl_capture_is_capturing(void) {
    @autoreleasepool {
        MTLCaptureManager *mgr = [MTLCaptureManager sharedCaptureManager];
        return (mgr != nil && [mgr isCapturing]) ? 1 : 0;
    }
}

// ---------------------------------------------------------------------------
// MTL4FXSpatialScaler
// ---------------------------------------------------------------------------
int32_t aspf_mtl4fx_supports_spatial(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        Class cls = NSClassFromString(@"MTLFXSpatialScalerDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportsMetal4FX:)]) {
            return [MTLFXSpatialScalerDescriptor supportsMetal4FX:dev] ? 1 : 0;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

aspf_mtl_t aspf_mtl4fx_spatial_new(
    aspf_mtl_t dev_h, aspf_mtl_t compiler_h,
    uint32_t in_w, uint32_t in_h, uint32_t out_w, uint32_t out_h,
    uint32_t color_fmt, uint32_t out_fmt, uint32_t color_mode
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_h);
        if (dev == nil || compiler == nil || in_w == 0 || in_h == 0 || out_w == 0 || out_h == 0) {
            return 0;
        }
        if (!aspf_mtl4fx_supports_spatial(dev_h)) {
            return 0;
        }
        @autoreleasepool {
            MTLFXSpatialScalerDescriptor *desc = nil;
            id<MTL4FXSpatialScaler> scaler = nil;
            @try {
                desc = [MTLFXSpatialScalerDescriptor new];
                if (desc != nil && [desc respondsToSelector:@selector(newSpatialScalerWithDevice:compiler:)]) {
                    desc.inputWidth = (NSUInteger)in_w;
                    desc.inputHeight = (NSUInteger)in_h;
                    desc.outputWidth = (NSUInteger)out_w;
                    desc.outputHeight = (NSUInteger)out_h;
                    desc.colorTextureFormat = (MTLPixelFormat)(NSUInteger)color_fmt;
                    desc.outputTextureFormat = (MTLPixelFormat)(NSUInteger)out_fmt;
                    desc.colorProcessingMode = (MTLFXSpatialScalerColorProcessingMode)(NSInteger)color_mode;
                    scaler = [desc newSpatialScalerWithDevice:dev compiler:compiler];
                }
            } @catch (NSException *ex) {
                (void)ex;
                scaler = nil;
            }
            return aspf_wrap(scaler);
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

void aspf_mtl4fx_spatial_encode(
    aspf_mtl_t scaler_h, aspf_mtl_t cb_h, aspf_mtl_t color_tex_h, aspf_mtl_t out_tex_h,
    uint32_t content_w, uint32_t content_h, aspf_mtl_t fence_opt_h
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXSpatialScaler> scaler = (id<MTL4FXSpatialScaler>)aspf_unwrap(scaler_h);
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTLTexture> color_tex = (id<MTLTexture>)aspf_unwrap(color_tex_h);
        id<MTLTexture> out_tex = (id<MTLTexture>)aspf_unwrap(out_tex_h);
        if (scaler == nil || cb == nil || color_tex == nil || out_tex == nil ||
            !aspf_handle_opt_valid(fence_opt_h)) {
            return;
        }
        NSUInteger req_w = (content_w != 0u) ? (NSUInteger)content_w : scaler.inputWidth;
        NSUInteger req_h = (content_h != 0u) ? (NSUInteger)content_h : scaler.inputHeight;
        if (color_tex.width < req_w || color_tex.height < req_h ||
            out_tex.width < scaler.outputWidth || out_tex.height < scaler.outputHeight ||
            color_tex.pixelFormat != scaler.colorTextureFormat ||
            out_tex.pixelFormat != scaler.outputTextureFormat) {
            return;
        }
        @autoreleasepool {
            BOOL has_fence = ASPF_RESPONDS(scaler, setFence:);
            id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(fence_opt_h);
            @try {
                scaler.colorTexture = color_tex;
                scaler.outputTexture = out_tex;
                scaler.inputContentWidth = (NSUInteger)content_w;
                scaler.inputContentHeight = (NSUInteger)content_h;
                if (has_fence) {
                    scaler.fence = fence;
                }
                [scaler encodeToCommandBuffer:cb];
            } @catch (NSException *ex) {
                (void)ex;
            }
            // Clear transient attachments so cached scalers never retain stale textures/fences across frames.
            @try {
                scaler.colorTexture = nil;
                scaler.outputTexture = nil;
                if (has_fence) {
                    scaler.fence = nil;
                }
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// v2 ABI layout assertions (all 17 zero-pad structs + Metal mirror structs)
// ---------------------------------------------------------------------------
_Static_assert(sizeof(aspf_mtl_size_align_t) == 16 && _Alignof(aspf_mtl_size_align_t) == 8, "aspf_mtl_size_align_t layout");
_Static_assert(sizeof(aspf_mtl_tex_info_t) == 48 && _Alignof(aspf_mtl_tex_info_t) == 4, "aspf_mtl_tex_info_t layout");
_Static_assert(sizeof(aspf_mtl_heap_desc_t) == 24 && _Alignof(aspf_mtl_heap_desc_t) == 8, "aspf_mtl_heap_desc_t layout");
_Static_assert(sizeof(aspf_mtl_stencil_desc_t) == 24 && _Alignof(aspf_mtl_stencil_desc_t) == 4, "aspf_mtl_stencil_desc_t layout");
_Static_assert(sizeof(aspf_mtl_depth_stencil_desc_t) == 64 && _Alignof(aspf_mtl_depth_stencil_desc_t) == 4, "aspf_mtl_depth_stencil_desc_t layout");
_Static_assert(sizeof(aspf_mtl_sampler_desc_v2_t) == 64 && _Alignof(aspf_mtl_sampler_desc_v2_t) == 4, "aspf_mtl_sampler_desc_v2_t layout");
_Static_assert(sizeof(aspf_mtl_vtx_layout_v2_t) == 16 && _Alignof(aspf_mtl_vtx_layout_v2_t) == 4, "aspf_mtl_vtx_layout_v2_t layout");
_Static_assert(sizeof(aspf_mtl4_render_pso_opts_t) == 40 && _Alignof(aspf_mtl4_render_pso_opts_t) == 4, "aspf_mtl4_render_pso_opts_t layout");
_Static_assert(sizeof(aspf_mtl4_compute_pso_opts_t) == 40 && _Alignof(aspf_mtl4_compute_pso_opts_t) == 4, "aspf_mtl4_compute_pso_opts_t layout");
_Static_assert(sizeof(aspf_mtl4_rp_color_v2_t) == 88 && _Alignof(aspf_mtl4_rp_color_v2_t) == 8, "aspf_mtl4_rp_color_v2_t layout");
_Static_assert(sizeof(aspf_mtl4_rp_depth_t) == 64 && _Alignof(aspf_mtl4_rp_depth_t) == 8, "aspf_mtl4_rp_depth_t layout");
_Static_assert(sizeof(aspf_mtl4_rp_stencil_t) == 56 && _Alignof(aspf_mtl4_rp_stencil_t) == 8, "aspf_mtl4_rp_stencil_t layout");
_Static_assert(sizeof(aspf_mtl_sample_pos_t) == 8 && _Alignof(aspf_mtl_sample_pos_t) == 4, "aspf_mtl_sample_pos_t layout");
_Static_assert(sizeof(aspf_mtl4_rp_desc_t) == 40 && _Alignof(aspf_mtl4_rp_desc_t) == 8, "aspf_mtl4_rp_desc_t layout");
_Static_assert(sizeof(aspf_mtl_viewport_t) == 48 && _Alignof(aspf_mtl_viewport_t) == 8, "aspf_mtl_viewport_t layout");
_Static_assert(sizeof(aspf_mtl_scissor_t) == 16 && _Alignof(aspf_mtl_scissor_t) == 4, "aspf_mtl_scissor_t layout");
_Static_assert(sizeof(aspf_mtl_layer_metrics_t) == 40 && _Alignof(aspf_mtl_layer_metrics_t) == 8, "aspf_mtl_layer_metrics_t layout");
_Static_assert(sizeof(MTLSamplePosition) == sizeof(aspf_mtl_sample_pos_t), "MTLSamplePosition size");
_Static_assert(sizeof(MTLViewport) == sizeof(aspf_mtl_viewport_t), "MTLViewport size");

// ---------------------------------------------------------------------------
// v2: Device capability & alignment queries (7)
// ---------------------------------------------------------------------------
int32_t aspf_mtl_device_supports_float32_filtering(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return (dev != nil && [dev supports32BitFloatFiltering]) ? 1 : 0;
}

int32_t aspf_mtl_device_supports_bc_compression(aspf_mtl_t dev_h) {
#if TARGET_OS_OSX
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev != nil && ASPF_RESPONDS(dev, supportsBCTextureCompression)) {
        return [dev supportsBCTextureCompression] ? 1 : 0;
    }
#else
    (void)dev_h;
#endif
    return 0;
}

uint64_t aspf_mtl_device_min_linear_tex_align(aspf_mtl_t dev_h, uint32_t pixel_format) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    return (uint64_t)[dev minimumLinearTextureAlignmentForPixelFormat:(MTLPixelFormat)(NSUInteger)pixel_format];
}

uint64_t aspf_mtl_device_min_tex_buf_align(aspf_mtl_t dev_h, uint32_t pixel_format) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    return (uint64_t)[dev minimumTextureBufferAlignmentForPixelFormat:(MTLPixelFormat)(NSUInteger)pixel_format];
}

int32_t aspf_mtl_device_heap_buffer_size_align(
    aspf_mtl_t dev_h, uint64_t len, uint32_t options, aspf_mtl_size_align_t *out
) {
    if (out == NULL) {
        return -1;
    }
    out->size = 0;
    out->align = 0;
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || aspf_options_storage_mode(options) == MTLStorageModeMemoryless) {
        return -1;
    }
    int32_t rc = -1;
    @try {
        MTLSizeAndAlign sa = [dev heapBufferSizeAndAlignWithLength:(NSUInteger)len
                                                           options:(MTLResourceOptions)(NSUInteger)options];
        out->size = (uint64_t)sa.size;
        out->align = (uint64_t)sa.align;
        rc = 0;
    } @catch (NSException *ex) {
        (void)ex;
        rc = -1;
    }
    return rc;
}

int32_t aspf_mtl_device_heap_texture_size_align(
    aspf_mtl_t dev_h, const aspf_mtl_tex_desc_t *desc, aspf_mtl_size_align_t *out
) {
    if (out == NULL) {
        return -1;
    }
    out->size = 0;
    out->align = 0;
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0) {
        return -1;
    }
    @autoreleasepool {
        MTLTextureDescriptor *td = nil;
        int32_t rc = -1;
        @try {
            td = aspf_make_tex_desc(desc);
            if (td != nil) {
                MTLSizeAndAlign sa = [dev heapTextureSizeAndAlignWithDescriptor:td];
                out->size = (uint64_t)sa.size;
                out->align = (uint64_t)sa.align;
                rc = 0;
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    }
}

uint64_t aspf_mtl_device_timestamp_frequency(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        if (ASPF_RESPONDS(dev, queryTimestampFrequency)) {
            return [dev queryTimestampFrequency];
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

// ---------------------------------------------------------------------------
// v2: Resource / object labels, introspection & buffer-backed textures (5)
// ---------------------------------------------------------------------------
void aspf_mtl_object_set_label(aspf_mtl_t obj_h, const char *label) {
    id obj = aspf_unwrap(obj_h);
    if (obj == nil || !ASPF_RESPONDS(obj, setLabel:)) {
        return;
    }
    @autoreleasepool {
        NSString *ns_label = nil;
        if (aspf_cstr_nonempty(label)) {
            ns_label = [NSString stringWithUTF8String:label];
            if (ns_label == nil) {
                return;
            }
        }
        @try {
            ((void (*)(id, SEL, NSString *))objc_msgSend)(obj, @selector(setLabel:), ns_label);
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
}

uint32_t aspf_mtl_resource_storage_mode(aspf_mtl_t res_h) {
    id obj = aspf_unwrap(res_h);
    if (obj == nil || !ASPF_RESPONDS(obj, storageMode)) {
        return 0;
    }
    return (uint32_t)[(id<MTLResource>)obj storageMode];
}

uint32_t aspf_mtl_resource_options(aspf_mtl_t res_h) {
    id obj = aspf_unwrap(res_h);
    if (obj == nil || !ASPF_RESPONDS(obj, resourceOptions)) {
        return 0;
    }
    return (uint32_t)[(id<MTLResource>)obj resourceOptions];
}

int32_t aspf_mtl_texture_get_info(aspf_mtl_t tex_h, aspf_mtl_tex_info_t *out) {
    if (out == NULL) {
        return -1;
    }
    memset(out, 0, sizeof(*out));
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    if (tex == nil) {
        return -1;
    }
    out->texture_type = (uint32_t)[tex textureType];
    out->pixel_format = (uint32_t)[tex pixelFormat];
    out->width = (uint32_t)[tex width];
    out->height = (uint32_t)[tex height];
    out->depth = (uint32_t)[tex depth];
    out->mipmap_level_count = (uint32_t)[tex mipmapLevelCount];
    out->sample_count = (uint32_t)[tex sampleCount];
    out->array_length = (uint32_t)[tex arrayLength];
    out->usage = (uint32_t)[tex usage];
    out->storage_mode = (uint32_t)[tex storageMode];
    out->framebuffer_only = [tex isFramebufferOnly] ? 1u : 0u;
    out->_pad = 0;
    return 0;
}

aspf_mtl_t aspf_mtl_buffer_new_texture(
    aspf_mtl_t buf_h, const aspf_mtl_tex_desc_t *desc,
    uint64_t offset, uint64_t bytes_per_row, const char *label
) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    if (buf == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0) {
        return 0;
    }
    if (offset > (uint64_t)[buf length]) {
        return 0;
    }
    @autoreleasepool {
        MTLTextureDescriptor *td = nil;
        id<MTLTexture> tex = nil;
        NSString *ns_label = nil;
        @try {
            td = aspf_make_tex_desc(desc);
            if (td != nil) {
                tex = [buf newTextureWithDescriptor:td
                                             offset:(NSUInteger)offset
                                        bytesPerRow:(NSUInteger)bytes_per_row];
                if (tex != nil) {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        tex.label = ns_label;
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            tex = nil;
        }
        return aspf_wrap(tex);
    }
}

// ---------------------------------------------------------------------------
// v2: MTLHeap & placed allocation (8)
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_heap_new(
    aspf_mtl_t dev_h, const aspf_mtl_heap_desc_t *desc, const char *label, char *err, uint32_t err_cap
) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL || desc->size == 0 || desc->heap_type > 2u ||
        aspf_options_storage_mode(desc->resource_options) == MTLStorageModeMemoryless) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLHeapDescriptor arguments");
        return 0;
    }
    @autoreleasepool {
        MTLHeapDescriptor *hd = nil;
        id<MTLHeap> heap = nil;
        NSString *ns_label = nil;
        BOOL ready = YES;
        @try {
            hd = [MTLHeapDescriptor new];
            if (hd == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLHeapDescriptor allocation failed");
                ready = NO;
            }
            if (ready) {
                hd.size = (NSUInteger)desc->size;
                hd.type = (MTLHeapType)(NSInteger)desc->heap_type;
                hd.resourceOptions = (MTLResourceOptions)(NSUInteger)desc->resource_options;
                if (desc->max_sparse_page_size != 0) {
                    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
                        if ([hd respondsToSelector:@selector(setMaxCompatiblePlacementSparsePageSize:)]) {
                            hd.maxCompatiblePlacementSparsePageSize = (MTLSparsePageSize)(NSInteger)desc->max_sparse_page_size;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setMaxCompatiblePlacementSparsePageSize: unavailable on this OS");
                            ready = NO;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "maxCompatiblePlacementSparsePageSize requires macOS 26.0 / iOS 26.0 or later");
                        ready = NO;
                    }
                }
            }
            if (ready) {
                heap = [dev newHeapWithDescriptor:hd];
                if (heap == nil) {
                    aspf_write_err_cstr(err, err_cap, "newHeapWithDescriptor returned nil");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        heap.label = ns_label;
                    }
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newHeapWithDescriptor");
            heap = nil;
        }
        return aspf_wrap(heap);
    }
}

uint64_t aspf_mtl_heap_size(aspf_mtl_t heap_h) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    return heap != nil ? (uint64_t)[heap size] : 0;
}

uint64_t aspf_mtl_heap_used_size(aspf_mtl_t heap_h) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    return heap != nil ? (uint64_t)[heap usedSize] : 0;
}

uint64_t aspf_mtl_heap_current_allocated_size(aspf_mtl_t heap_h) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    return heap != nil ? (uint64_t)[heap currentAllocatedSize] : 0;
}

static BOOL aspf_heap_placement_fits(uint64_t heap_size, uint64_t offset, MTLSizeAndAlign sa) {
    if (sa.size == 0 || sa.align == 0) {
        return NO;
    }
    if ((offset % (uint64_t)sa.align) != 0) {
        return NO;
    }
    if (offset > heap_size || (uint64_t)sa.size > heap_size - offset) {
        return NO;
    }
    return YES;
}

aspf_mtl_t aspf_mtl_heap_new_buffer(aspf_mtl_t heap_h, uint64_t len, uint32_t options, const char *label) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    if (heap == nil || len == 0 || heap.type != MTLHeapTypeAutomatic ||
        aspf_options_storage_mode(options) == MTLStorageModeMemoryless) {
        return 0;
    }
    @autoreleasepool {
        id<MTLBuffer> buf = nil;
        NSString *ns_label = nil;
        @try {
            buf = [heap newBufferWithLength:(NSUInteger)len options:(MTLResourceOptions)(NSUInteger)options];
            if (buf != nil) {
                ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) {
                    buf.label = ns_label;
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            buf = nil;
        }
        return aspf_wrap(buf);
    }
}

aspf_mtl_t aspf_mtl_heap_new_buffer_at(aspf_mtl_t heap_h, uint64_t len, uint32_t options, uint64_t offset, const char *label) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    if (heap == nil || len == 0 || heap.type != MTLHeapTypePlacement ||
        aspf_options_storage_mode(options) == MTLStorageModeMemoryless) {
        return 0;
    }
    @autoreleasepool {
        id<MTLDevice> dev = [heap device];
        id<MTLBuffer> buf = nil;
        NSString *ns_label = nil;
        @try {
            MTLSizeAndAlign sa = [dev heapBufferSizeAndAlignWithLength:(NSUInteger)len
                                                               options:(MTLResourceOptions)(NSUInteger)options];
            if (aspf_heap_placement_fits((uint64_t)[heap size], offset, sa)) {
                buf = [heap newBufferWithLength:(NSUInteger)len
                                        options:(MTLResourceOptions)(NSUInteger)options
                                         offset:(NSUInteger)offset];
                if (buf != nil) {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        buf.label = ns_label;
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            buf = nil;
        }
        return aspf_wrap(buf);
    }
}

aspf_mtl_t aspf_mtl_heap_new_texture(aspf_mtl_t heap_h, const aspf_mtl_tex_desc_t *desc, const char *label) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    if (heap == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0 ||
        heap.type != MTLHeapTypeAutomatic) {
        return 0;
    }
    @autoreleasepool {
        MTLTextureDescriptor *td = nil;
        id<MTLTexture> tex = nil;
        NSString *ns_label = nil;
        @try {
            td = aspf_make_tex_desc(desc);
            if (td != nil) {
                tex = [heap newTextureWithDescriptor:td];
                if (tex != nil) {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        tex.label = ns_label;
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            tex = nil;
        }
        return aspf_wrap(tex);
    }
}

aspf_mtl_t aspf_mtl_heap_new_texture_at(aspf_mtl_t heap_h, const aspf_mtl_tex_desc_t *desc, uint64_t offset, const char *label) {
    id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
    if (heap == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0 ||
        heap.type != MTLHeapTypePlacement) {
        return 0;
    }
    @autoreleasepool {
        id<MTLDevice> dev = [heap device];
        MTLTextureDescriptor *td = nil;
        id<MTLTexture> tex = nil;
        NSString *ns_label = nil;
        @try {
            td = aspf_make_tex_desc(desc);
            if (td != nil) {
                MTLSizeAndAlign sa = [dev heapTextureSizeAndAlignWithDescriptor:td];
                if (aspf_heap_placement_fits((uint64_t)[heap size], offset, sa)) {
                    tex = [heap newTextureWithDescriptor:td offset:(NSUInteger)offset];
                    if (tex != nil) {
                        ns_label = aspf_nsstr_opt(label);
                        if (ns_label != nil) {
                            tex.label = ns_label;
                        }
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            tex = nil;
        }
        return aspf_wrap(tex);
    }
}

// ---------------------------------------------------------------------------
// v2: MTLTextureViewPool (macOS/iOS 26.0+) (5)
// ---------------------------------------------------------------------------
int32_t aspf_mtl_device_supports_tex_view_pool(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        static Class s_desc_cls = Nil;
        static dispatch_once_t s_once;
        dispatch_once(&s_once, ^{
            s_desc_cls = NSClassFromString(@"MTLResourceViewPoolDescriptor");
        });
        if (s_desc_cls != Nil &&
            ASPF_RESPONDS(dev, newTextureViewPoolWithDescriptor:error:)) {
            return 1;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

aspf_mtl_t aspf_mtl_tex_view_pool_new(
    aspf_mtl_t dev_h, uint32_t view_count, const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || view_count == 0) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice or zero view_count");
            return 0;
        }
        if (!aspf_mtl_device_supports_tex_view_pool(dev_h)) {
            aspf_write_err_cstr(err, err_cap, "MTLTextureViewPool unavailable on this device");
            return 0;
        }
        @autoreleasepool {
            MTLResourceViewPoolDescriptor *desc = nil;
            NSString *ns_label = nil;
            NSError *ns_err = nil;
            id<MTLTextureViewPool> pool = nil;
            @try {
                desc = [MTLResourceViewPoolDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTLResourceViewPoolDescriptor allocation failed");
                } else {
                    desc.resourceViewCount = (NSUInteger)view_count;
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        desc.label = ns_label;
                    }
                    pool = [dev newTextureViewPoolWithDescriptor:desc error:&ns_err];
                    if (pool == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newTextureViewPoolWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newTextureViewPoolWithDescriptor");
                pool = nil;
            }
            return aspf_wrap(pool);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTLTextureViewPool requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

uint64_t aspf_mtl_tex_view_pool_set(aspf_mtl_t pool_h, aspf_mtl_t tex_h, uint32_t index) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTextureViewPool> pool = (id<MTLTextureViewPool>)aspf_unwrap(pool_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (pool == nil || tex == nil || (NSUInteger)index >= [pool resourceViewCount]) {
            return 0;
        }
        uint64_t rid = 0;
        @try {
            rid = [pool setTextureView:tex atIndex:(NSUInteger)index]._impl;
        } @catch (NSException *ex) {
            (void)ex;
            rid = 0;
        }
        return rid;
    ASPF_MTL_AVAIL_POP }
    return 0;
}

uint64_t aspf_mtl_tex_view_pool_set_desc(
    aspf_mtl_t pool_h, aspf_mtl_t tex_h, uint32_t pixel_format, uint32_t tex_type,
    uint32_t level_loc, uint32_t level_len, uint32_t slice_loc, uint32_t slice_len,
    uint32_t swizzle_rgba_packed, float min_lod, uint32_t index
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTextureViewPool> pool = (id<MTLTextureViewPool>)aspf_unwrap(pool_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (pool == nil || tex == nil || level_len == 0 || slice_len == 0 ||
            isnan(min_lod) || (min_lod >= 0.0f && !isfinite(min_lod)) ||
            (NSUInteger)index >= [pool resourceViewCount]) {
            return 0;
        }
        @autoreleasepool {
            MTLTextureViewDescriptor *vd = nil;
            uint64_t rid = 0;
            BOOL ready = YES;
            @try {
                vd = [MTLTextureViewDescriptor new];
                if (vd == nil) {
                    ready = NO;
                }
                if (ready) {
                    vd.pixelFormat = (MTLPixelFormat)(NSUInteger)pixel_format;
                    vd.textureType = (MTLTextureType)(NSUInteger)tex_type;
                    vd.levelRange = NSMakeRange((NSUInteger)level_loc, (NSUInteger)level_len);
                    vd.sliceRange = NSMakeRange((NSUInteger)slice_loc, (NSUInteger)slice_len);
                    vd.swizzle = aspf_unpack_swizzle(swizzle_rgba_packed);
                    if (min_lod >= 0.0f) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if (!aspf_mtl_supports_tex_view_min_lod() ||
                                !ASPF_RESPONDS(vd, setMinLOD:)) {
                                ready = NO;
                            } else {
                                vd.minLOD = min_lod;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            ready = NO;
                        }
                    }
                }
                if (ready) {
                    rid = [pool setTextureView:tex descriptor:vd atIndex:(NSUInteger)index]._impl;
                }
            } @catch (NSException *ex) {
                (void)ex;
                rid = 0;
            }
            return rid;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

uint64_t aspf_mtl_tex_view_pool_set_buffer(
    aspf_mtl_t pool_h, aspf_mtl_t buf_h, const aspf_mtl_tex_desc_t *desc,
    uint64_t offset, uint64_t bytes_per_row, uint32_t index
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTextureViewPool> pool = (id<MTLTextureViewPool>)aspf_unwrap(pool_h);
        id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
        if (pool == nil || buf == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0 ||
            offset > (uint64_t)[buf length] || (NSUInteger)index >= [pool resourceViewCount]) {
            return 0;
        }
        @autoreleasepool {
            MTLTextureDescriptor *td = nil;
            uint64_t rid = 0;
            @try {
                td = aspf_make_tex_desc(desc);
                if (td != nil) {
                    rid = [pool setTextureViewFromBuffer:buf
                                              descriptor:td
                                                  offset:(NSUInteger)offset
                                             bytesPerRow:(NSUInteger)bytes_per_row
                                                 atIndex:(NSUInteger)index]._impl;
                }
            } @catch (NSException *ex) {
                (void)ex;
                rid = 0;
            }
            return rid;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

// ---------------------------------------------------------------------------
// v2: Depth/stencil state, Sampler v2, ArgumentTable stride (3; new_v2 above)
// ---------------------------------------------------------------------------
static BOOL aspf_stencil_desc_valid(const aspf_mtl_stencil_desc_t *s) {
    return s->compare_fn <= 7u && s->stencil_fail_op <= 7u &&
           s->depth_fail_op <= 7u && s->depth_stencil_pass_op <= 7u;
}

static void aspf_fill_stencil_desc(MTLStencilDescriptor *dst, const aspf_mtl_stencil_desc_t *src) {
    dst.stencilCompareFunction = (MTLCompareFunction)(NSUInteger)src->compare_fn;
    dst.stencilFailureOperation = (MTLStencilOperation)(NSUInteger)src->stencil_fail_op;
    dst.depthFailureOperation = (MTLStencilOperation)(NSUInteger)src->depth_fail_op;
    dst.depthStencilPassOperation = (MTLStencilOperation)(NSUInteger)src->depth_stencil_pass_op;
    dst.readMask = src->read_mask;
    dst.writeMask = src->write_mask;
}

aspf_mtl_t aspf_mtl_depth_stencil_new(aspf_mtl_t dev_h, const aspf_mtl_depth_stencil_desc_t *desc, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL || desc->depth_compare_fn > 7u) {
        return 0;
    }
    if ((desc->has_front_stencil != 0 && !aspf_stencil_desc_valid(&desc->front)) ||
        (desc->has_back_stencil != 0 && !aspf_stencil_desc_valid(&desc->back))) {
        return 0;
    }
    @autoreleasepool {
        MTLDepthStencilDescriptor *dsd = nil;
        MTLStencilDescriptor *fs = nil;
        MTLStencilDescriptor *bs = nil;
        NSString *ns_label = nil;
        id<MTLDepthStencilState> state = nil;
        BOOL ready = YES;
        @try {
            dsd = [MTLDepthStencilDescriptor new];
            if (dsd == nil) {
                ready = NO;
            }
            if (ready) {
                dsd.depthCompareFunction = (MTLCompareFunction)(NSUInteger)desc->depth_compare_fn;
                dsd.depthWriteEnabled = desc->depth_write_enable != 0;
                if (desc->has_front_stencil != 0) {
                    fs = [MTLStencilDescriptor new];
                    if (fs == nil) {
                        ready = NO;
                    } else {
                        aspf_fill_stencil_desc(fs, &desc->front);
                        dsd.frontFaceStencil = fs;
                    }
                }
            }
            if (ready && desc->has_back_stencil != 0) {
                bs = [MTLStencilDescriptor new];
                if (bs == nil) {
                    ready = NO;
                } else {
                    aspf_fill_stencil_desc(bs, &desc->back);
                    dsd.backFaceStencil = bs;
                }
            }
            if (ready) {
                ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) {
                    dsd.label = ns_label;
                }
                state = [dev newDepthStencilStateWithDescriptor:dsd];
            }
        } @catch (NSException *ex) {
            (void)ex;
            state = nil;
        }
        return aspf_wrap(state);
    }
}

aspf_mtl_t aspf_mtl_sampler_new_v2(
    aspf_mtl_t dev_h, const aspf_mtl_sampler_desc_v2_t *desc, const char *label, char *err, uint32_t err_cap
) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice or sampler descriptor");
        return 0;
    }
    if (desc->min_filter > 1u || desc->mag_filter > 1u || desc->mip_filter > 2u ||
        desc->max_anisotropy > 16u ||
        desc->s_addr > 5u || desc->t_addr > 5u || desc->r_addr > 5u ||
        desc->border_color > 2u || desc->reduction_mode > 2u || desc->compare_fn > 7u ||
        isnan(desc->lod_min_clamp) || isnan(desc->lod_max_clamp) || !isfinite(desc->lod_bias)) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLSamplerDescriptor v2 field value");
        return 0;
    }
    @autoreleasepool {
        MTLSamplerDescriptor *sd = nil;
        NSString *ns_label = nil;
        id<MTLSamplerState> smp = nil;
        BOOL ready = YES;
        @try {
            sd = [MTLSamplerDescriptor new];
            if (sd == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLSamplerDescriptor allocation failed");
                ready = NO;
            }
            if (ready) {
                sd.minFilter = (MTLSamplerMinMagFilter)(NSUInteger)desc->min_filter;
                sd.magFilter = (MTLSamplerMinMagFilter)(NSUInteger)desc->mag_filter;
                sd.mipFilter = (MTLSamplerMipFilter)(NSUInteger)desc->mip_filter;
                if (desc->max_anisotropy != 0) {
                    sd.maxAnisotropy = (NSUInteger)desc->max_anisotropy;
                }
                sd.sAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->s_addr;
                sd.tAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->t_addr;
                sd.rAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->r_addr;
                sd.borderColor = (MTLSamplerBorderColor)(NSUInteger)desc->border_color;
                sd.compareFunction = (MTLCompareFunction)(NSUInteger)desc->compare_fn;
                sd.lodMinClamp = desc->lod_min_clamp;
                sd.lodMaxClamp = desc->lod_max_clamp;
                sd.normalizedCoordinates = desc->normalized_coords != 0;
                sd.supportArgumentBuffers = desc->support_arg_buffers != 0;
                ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) {
                    sd.label = ns_label;
                }
                if (desc->reduction_mode != 0) {
                    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
                        if ([sd respondsToSelector:@selector(setReductionMode:)]) {
                            sd.reductionMode = (MTLSamplerReductionMode)(NSUInteger)desc->reduction_mode;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setReductionMode: unavailable on this OS");
                            ready = NO;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "sampler reductionMode requires macOS 26.0 / iOS 26.0 or later");
                        ready = NO;
                    }
                }
            }
            if (ready && desc->lod_bias != 0.0f) {
                if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
                    if ([sd respondsToSelector:@selector(setLodBias:)]) {
                        sd.lodBias = desc->lod_bias;
                    } else {
                        aspf_write_err_cstr(err, err_cap, "setLodBias: unavailable on this OS");
                        ready = NO;
                    }
                ASPF_MTL_AVAIL_POP } else {
                    aspf_write_err_cstr(err, err_cap, "sampler lodBias requires macOS 26.0 / iOS 26.0 or later");
                    ready = NO;
                }
            }
            if (ready) {
                smp = [dev newSamplerStateWithDescriptor:sd];
                if (smp == nil) {
                    aspf_write_err_cstr(err, err_cap, "newSamplerStateWithDescriptor returned nil");
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newSamplerStateWithDescriptor");
            smp = nil;
        }
        return aspf_wrap(smp);
    }
}

void aspf_mtl4_arg_table_set_address_stride(aspf_mtl_t tbl_h, uint64_t gpu_addr, uint64_t stride, uint32_t idx) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setAddress:gpu_addr attributeStride:(NSUInteger)stride atIndex:(NSUInteger)idx];
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// v2: Queue, CommandBuffer & Encoder batch residency / debug markers (9)
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_queue_new_labeled(aspf_mtl_t dev_h, const char *label, char *err, uint32_t err_cap) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice");
            return 0;
        }
        @autoreleasepool {
            MTL4CommandQueueDescriptor *desc = nil;
            NSString *ns_label = nil;
            NSError *ns_err = nil;
            id<MTL4CommandQueue> q = nil;
            @try {
                desc = [MTL4CommandQueueDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4CommandQueueDescriptor allocation failed");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        desc.label = ns_label;
                    }
                    q = [dev newMTL4CommandQueueWithDescriptor:desc error:&ns_err];
                    if (q == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newMTL4CommandQueueWithDescriptor failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newMTL4CommandQueueWithDescriptor");
                q = nil;
            }
            aspf_track_owning_device(q, dev);
            aspf_queue_attach_async(q);
            return aspf_wrap(q);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static void aspf_queue_residency_batch(id<MTL4CommandQueue> q, const aspf_mtl_t *sets, uint32_t count, BOOL is_add) {
    __unsafe_unretained id<MTLResidencySet> stack[64];
    uint32_t i = 0;
    while (i < count) {
        uint32_t n = 0;
        while (i < count && n < 64u) {
            id obj = aspf_unwrap(sets[i++]);
            if (obj != nil) {
                stack[n++] = (id<MTLResidencySet>)obj;
            }
        }
        if (n == 1u) {
            if (is_add) {
                [q addResidencySet:stack[0]];
            } else {
                [q removeResidencySet:stack[0]];
            }
        } else if (n > 1u) {
            if (is_add) {
                [q addResidencySets:stack count:(NSUInteger)n];
            } else {
                [q removeResidencySets:stack count:(NSUInteger)n];
            }
        }
    }
}

void aspf_mtl4_queue_add_residency_batch(aspf_mtl_t q_h, const aspf_mtl_t *sets, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q != nil && sets != NULL && count > 0) {
            aspf_queue_drain_async(q);
            aspf_queue_residency_batch(q, sets, count, YES);
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_queue_remove_residency_batch(aspf_mtl_t q_h, const aspf_mtl_t *sets, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q != nil && sets != NULL && count > 0) {
            aspf_queue_drain_async(q);
            aspf_queue_residency_batch(q, sets, count, NO);
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_cb_use_residency_batch(aspf_mtl_t cb_h, const aspf_mtl_t *sets, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb == nil || sets == NULL || count == 0) {
            return;
        }
        __unsafe_unretained id<MTLResidencySet> stack[64];
        uint32_t i = 0;
        while (i < count) {
            uint32_t n = 0;
            while (i < count && n < 64u) {
                id obj = aspf_unwrap(sets[i++]);
                if (obj != nil) {
                    stack[n++] = (id<MTLResidencySet>)obj;
                }
            }
            if (n == 1u) {
                [cb useResidencySet:stack[0]];
            } else if (n > 1u) {
                [cb useResidencySets:stack count:(NSUInteger)n];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

static inline NSString *aspf_debug_nsstr(const char *label) {
    if (aspf_cstr_nonempty(label)) {
        NSString *s = [NSString stringWithUTF8String:label];
        if (s != nil) {
            return s;
        }
    }
    return @"";
}

void aspf_mtl4_cb_push_debug_group(aspf_mtl_t cb_h, const char *label) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb != nil) {
            @autoreleasepool {
                [cb pushDebugGroup:aspf_debug_nsstr(label)];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_cb_pop_debug_group(aspf_mtl_t cb_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb != nil) {
            [cb popDebugGroup];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_push_debug_group(aspf_mtl_t enc_h, const char *label) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            @autoreleasepool {
                [enc pushDebugGroup:aspf_debug_nsstr(label)];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_pop_debug_group(aspf_mtl_t enc_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc popDebugGroup];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_enc_insert_debug_signpost(aspf_mtl_t enc_h, const char *label) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            @autoreleasepool {
                [enc insertDebugSignpost:aspf_debug_nsstr(label)];
            }
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// v2: RenderPass v2 & RenderCommandEncoder state / instanced draws (14)
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_render_enc_begin_v2(
    aspf_mtl_t cb_h,
    const aspf_mtl4_rp_color_v2_t *colors, uint32_t color_count,
    const aspf_mtl4_rp_depth_t *depth_opt,
    const aspf_mtl4_rp_stencil_t *stencil_opt,
    const aspf_mtl4_rp_desc_t *rp_opt,
    const aspf_mtl_sample_pos_t *sample_pos_opt, uint32_t sample_pos_count,
    const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb == nil || (color_count > 0 && colors == NULL) || color_count > 8u ||
            (sample_pos_count > 0 && sample_pos_opt == NULL)) {
            aspf_write_err_cstr(err, err_cap, "invalid render pass v2 arguments");
            return 0;
        }
        for (uint32_t i = 0; i < color_count; ++i) {
            if (!aspf_handle_opt_valid(colors[i].texture) ||
                !aspf_handle_opt_valid(colors[i].resolve_texture)) {
                aspf_write_err_cstr(err, err_cap, "invalid render pass v2 color attachment handle");
                return 0;
            }
        }
        if (depth_opt != NULL && depth_opt->resolve_filter > 2u) {
            aspf_write_err_cstr(err, err_cap, "invalid depth resolve_filter (> 2)");
            return 0;
        }
        if (depth_opt != NULL &&
            (!aspf_handle_opt_valid(depth_opt->texture) ||
             !aspf_handle_opt_valid(depth_opt->resolve_texture))) {
            aspf_write_err_cstr(err, err_cap, "invalid render pass v2 depth attachment handle");
            return 0;
        }
        if (stencil_opt != NULL && stencil_opt->resolve_filter > 1u) {
            aspf_write_err_cstr(err, err_cap, "invalid stencil resolve_filter (> 1)");
            return 0;
        }
        if (stencil_opt != NULL &&
            (!aspf_handle_opt_valid(stencil_opt->texture) ||
             !aspf_handle_opt_valid(stencil_opt->resolve_texture))) {
            aspf_write_err_cstr(err, err_cap, "invalid render pass v2 stencil attachment handle");
            return 0;
        }
        uint32_t enc_opts = 0;
        if (rp_opt != NULL) {
            if (rp_opt->encoder_options > 3u || rp_opt->visibility_result_type > 1u) {
                aspf_write_err_cstr(err, err_cap, "invalid render pass v2 encoder_options or visibility_result_type");
                return 0;
            }
            if (!aspf_handle_opt_valid(rp_opt->visibility_result_buf)) {
                aspf_write_err_cstr(err, err_cap, "invalid render pass v2 visibility result buffer handle");
                return 0;
            }
            enc_opts = rp_opt->encoder_options;
        }
        @autoreleasepool {
            MTL4RenderPassDescriptor *pass = nil;
            MTLRenderPassColorAttachmentDescriptor *ca = nil;
            MTLRenderPassDepthAttachmentDescriptor *da = nil;
            MTLRenderPassStencilAttachmentDescriptor *sa = nil;
            id<MTL4RenderCommandEncoder> enc = nil;
            NSString *ns_label = nil;
            MTLSamplePosition sp_stack[16];
            MTLSamplePosition *sp_buf = NULL;
            BOOL ready = YES;
            if (sample_pos_count > 0) {
                if (sample_pos_count <= 16u) {
                    sp_buf = sp_stack;
                } else {
                    sp_buf = (MTLSamplePosition *)calloc((size_t)sample_pos_count, sizeof(MTLSamplePosition));
                    if (sp_buf == NULL) {
                        aspf_write_err_cstr(err, err_cap, "sample positions allocation failed");
                        return 0;
                    }
                }
                for (uint32_t i = 0; i < sample_pos_count; ++i) {
                    sp_buf[i] = MTLSamplePositionMake(sample_pos_opt[i].x, sample_pos_opt[i].y);
                }
            }
            @try {
                pass = [MTL4RenderPassDescriptor new];
                if (pass == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4RenderPassDescriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    for (uint32_t i = 0; i < color_count; ++i) {
                        ca = pass.colorAttachments[i];
                        ca.texture = (id<MTLTexture>)aspf_unwrap(colors[i].texture);
                        ca.level = (NSUInteger)colors[i].level;
                        ca.slice = (NSUInteger)colors[i].slice;
                        ca.depthPlane = (NSUInteger)colors[i].depth_plane;
                        ca.loadAction = (MTLLoadAction)(NSUInteger)colors[i].load_action;
                        ca.storeAction = (MTLStoreAction)(NSUInteger)colors[i].store_action;
                        if (colors[i].resolve_texture != 0) {
                            ca.resolveTexture = (id<MTLTexture>)aspf_unwrap(colors[i].resolve_texture);
                            ca.resolveLevel = (NSUInteger)colors[i].resolve_level;
                            ca.resolveSlice = (NSUInteger)colors[i].resolve_slice;
                            ca.resolveDepthPlane = (NSUInteger)colors[i].resolve_depth_plane;
                        }
                        ca.clearColor = MTLClearColorMake(
                            colors[i].clear_r, colors[i].clear_g, colors[i].clear_b, colors[i].clear_a);
                    }
                    if (depth_opt != NULL) {
                        da = pass.depthAttachment;
                        da.texture = (id<MTLTexture>)aspf_unwrap(depth_opt->texture);
                        da.level = (NSUInteger)depth_opt->level;
                        da.slice = (NSUInteger)depth_opt->slice;
                        da.depthPlane = (NSUInteger)depth_opt->depth_plane;
                        da.loadAction = (MTLLoadAction)(NSUInteger)depth_opt->load_action;
                        da.storeAction = (MTLStoreAction)(NSUInteger)depth_opt->store_action;
                        da.depthResolveFilter = (MTLMultisampleDepthResolveFilter)(NSUInteger)depth_opt->resolve_filter;
                        if (depth_opt->resolve_texture != 0) {
                            da.resolveTexture = (id<MTLTexture>)aspf_unwrap(depth_opt->resolve_texture);
                            da.resolveLevel = (NSUInteger)depth_opt->resolve_level;
                            da.resolveSlice = (NSUInteger)depth_opt->resolve_slice;
                            da.resolveDepthPlane = (NSUInteger)depth_opt->resolve_depth_plane;
                        }
                        da.clearDepth = depth_opt->clear_depth;
                    }
                    if (stencil_opt != NULL) {
                        sa = pass.stencilAttachment;
                        sa.texture = (id<MTLTexture>)aspf_unwrap(stencil_opt->texture);
                        sa.level = (NSUInteger)stencil_opt->level;
                        sa.slice = (NSUInteger)stencil_opt->slice;
                        sa.depthPlane = (NSUInteger)stencil_opt->depth_plane;
                        sa.loadAction = (MTLLoadAction)(NSUInteger)stencil_opt->load_action;
                        sa.storeAction = (MTLStoreAction)(NSUInteger)stencil_opt->store_action;
                        sa.stencilResolveFilter = (MTLMultisampleStencilResolveFilter)(NSUInteger)stencil_opt->resolve_filter;
                        if (stencil_opt->resolve_texture != 0) {
                            sa.resolveTexture = (id<MTLTexture>)aspf_unwrap(stencil_opt->resolve_texture);
                            sa.resolveLevel = (NSUInteger)stencil_opt->resolve_level;
                            sa.resolveSlice = (NSUInteger)stencil_opt->resolve_slice;
                            sa.resolveDepthPlane = (NSUInteger)stencil_opt->resolve_depth_plane;
                        }
                        sa.clearStencil = stencil_opt->clear_stencil;
                    }
                    if (rp_opt != NULL) {
                        if (rp_opt->render_target_width > 0) {
                            pass.renderTargetWidth = (NSUInteger)rp_opt->render_target_width;
                        }
                        if (rp_opt->render_target_height > 0) {
                            pass.renderTargetHeight = (NSUInteger)rp_opt->render_target_height;
                        }
                        if (rp_opt->render_target_array_length > 0) {
                            pass.renderTargetArrayLength = (NSUInteger)rp_opt->render_target_array_length;
                        }
                        if (rp_opt->default_raster_sample_count > 0) {
                            pass.defaultRasterSampleCount = (NSUInteger)rp_opt->default_raster_sample_count;
                        }
                        pass.supportColorAttachmentMapping = rp_opt->support_color_mapping != 0;
                        if (rp_opt->visibility_result_buf != 0) {
                            pass.visibilityResultBuffer = (id<MTLBuffer>)aspf_unwrap(rp_opt->visibility_result_buf);
                        }
                        pass.visibilityResultType = (MTLVisibilityResultType)(NSInteger)rp_opt->visibility_result_type;
                    }
                    if (sample_pos_count > 0) {
                        [pass setSamplePositions:sp_buf count:(NSUInteger)sample_pos_count];
                    }
                    if (enc_opts != 0) {
                        enc = [cb renderCommandEncoderWithDescriptor:pass
                                                             options:(MTL4RenderEncoderOptions)(NSUInteger)enc_opts];
                    } else {
                        enc = [cb renderCommandEncoderWithDescriptor:pass];
                    }
                    if (enc == nil) {
                        aspf_write_err_cstr(err, err_cap, "renderCommandEncoderWithDescriptor returned nil");
                    } else {
                        ns_label = aspf_nsstr_opt(label);
                        if (ns_label != nil) {
                            enc.label = ns_label;
                        }
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "renderCommandEncoderWithDescriptor");
                enc = nil;
            }
            if (sp_buf != NULL && sp_buf != sp_stack) {
                free(sp_buf);
            }
            return aspf_wrap(enc);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

void aspf_mtl4_render_enc_set_viewports(aspf_mtl_t enc_h, const aspf_mtl_viewport_t *vps, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || vps == NULL || count == 0) {
            return;
        }
        MTLViewport stack[16];
        MTLViewport *buf = stack;
        if (count > 16u) {
            buf = (MTLViewport *)calloc((size_t)count, sizeof(MTLViewport));
            if (buf == NULL) {
                return;
            }
        }
        for (uint32_t i = 0; i < count; ++i) {
            buf[i].originX = vps[i].x;
            buf[i].originY = vps[i].y;
            buf[i].width = vps[i].w;
            buf[i].height = vps[i].h;
            buf[i].znear = vps[i].znear;
            buf[i].zfar = vps[i].zfar;
        }
        @try {
            [enc setViewports:buf count:(NSUInteger)count];
        } @catch (NSException *ex) {
            (void)ex;
        }
        if (buf != stack) {
            free(buf);
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_scissors(aspf_mtl_t enc_h, const aspf_mtl_scissor_t *rects, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || rects == NULL || count == 0) {
            return;
        }
        MTLScissorRect stack[16];
        MTLScissorRect *buf = stack;
        if (count > 16u) {
            buf = (MTLScissorRect *)calloc((size_t)count, sizeof(MTLScissorRect));
            if (buf == NULL) {
                return;
            }
        }
        for (uint32_t i = 0; i < count; ++i) {
            buf[i].x = (NSUInteger)rects[i].x;
            buf[i].y = (NSUInteger)rects[i].y;
            buf[i].width = (NSUInteger)rects[i].w;
            buf[i].height = (NSUInteger)rects[i].h;
        }
        @try {
            [enc setScissorRects:buf count:(NSUInteger)count];
        } @catch (NSException *ex) {
            (void)ex;
        }
        if (buf != stack) {
            free(buf);
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_depth_stencil(aspf_mtl_t enc_h, aspf_mtl_t dss_opt_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || !aspf_handle_opt_valid(dss_opt_h)) {
            return;
        }
        [enc setDepthStencilState:(id<MTLDepthStencilState>)aspf_unwrap(dss_opt_h)];
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_blend_color(aspf_mtl_t enc_h, float r, float g, float b, float a) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setBlendColorRed:r green:g blue:b alpha:a];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_stencil_ref(aspf_mtl_t enc_h, uint32_t ref_val) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setStencilReferenceValue:ref_val];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_stencil_ref_sep(aspf_mtl_t enc_h, uint32_t front_ref, uint32_t back_ref) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setStencilFrontReferenceValue:front_ref backReferenceValue:back_ref];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_triangle_fill_mode(aspf_mtl_t enc_h, uint32_t fill_mode) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil && fill_mode <= 1u) {
            [enc setTriangleFillMode:(MTLTriangleFillMode)(NSUInteger)fill_mode];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_depth_bias(aspf_mtl_t enc_h, float bias, float slope_scale, float clamp) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setDepthBias:bias slopeScale:slope_scale clamp:clamp];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_depth_clip_mode(aspf_mtl_t enc_h, uint32_t clip_mode) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil && clip_mode <= 1u) {
            [enc setDepthClipMode:(MTLDepthClipMode)(NSUInteger)clip_mode];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_depth_bounds(aspf_mtl_t enc_h, float min_bound, float max_bound) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || !isfinite(min_bound) || !isfinite(max_bound) ||
            min_bound < 0.0f || max_bound > 1.0f || min_bound > max_bound) {
            return;
        }
        // WARNING: Apple AGX G15 drivers trap on setDepthTestMinBound:maxBound:;
        // callers must gate invocations to non-trapping GPUs/APIs.
        if (ASPF_RESPONDS(enc, setDepthTestMinBound:maxBound:)) {
            @try {
                [enc setDepthTestMinBound:min_bound maxBound:max_bound];
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_set_visibility_mode(aspf_mtl_t enc_h, uint32_t mode, uint64_t offset) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil && mode <= 2u) {
            [enc setVisibilityResultMode:(MTLVisibilityResultMode)(NSUInteger)mode offset:(NSUInteger)offset];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_draw_instanced(
    aspf_mtl_t enc_h, uint32_t prim_type,
    uint32_t vstart, uint32_t vcount, uint32_t inst_count, uint32_t base_inst
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                    vertexStart:(NSUInteger)vstart
                    vertexCount:(NSUInteger)vcount
                  instanceCount:(NSUInteger)inst_count
                   baseInstance:(NSUInteger)base_inst];
        }
    ASPF_MTL_AVAIL_POP }
}

void aspf_mtl4_render_enc_draw_indexed_instanced(
    aspf_mtl_t enc_h, uint32_t prim_type,
    uint32_t idx_count, uint32_t idx_type, uint64_t idx_gpu_addr, uint64_t idx_len,
    uint32_t inst_count, int32_t base_vertex, uint32_t base_inst
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawIndexedPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                            indexCount:(NSUInteger)idx_count
                             indexType:(MTLIndexType)(NSUInteger)idx_type
                           indexBuffer:idx_gpu_addr
                     indexBufferLength:(NSUInteger)idx_len
                         instanceCount:(NSUInteger)inst_count
                            baseVertex:(NSInteger)base_vertex
                          baseInstance:(NSUInteger)base_inst];
        }
    ASPF_MTL_AVAIL_POP }
}

// ---------------------------------------------------------------------------
// v2: ComputeCommandEncoder blit / copy / fill / mipmap / optimize (9)
// ---------------------------------------------------------------------------
int32_t aspf_mtl4_compute_enc_copy_buf(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint64_t src_off,
    aspf_mtl_t dst_h, uint64_t dst_off, uint64_t size
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLBuffer> src = (id<MTLBuffer>)aspf_unwrap(src_h);
        id<MTLBuffer> dst = (id<MTLBuffer>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil) {
            return -1;
        }
        uint64_t slen = (uint64_t)[src length];
        uint64_t dlen = (uint64_t)[dst length];
        if (src_off > slen || size > slen - src_off || dst_off > dlen || size > dlen - dst_off) {
            return -1;
        }
        if (size == 0) {
            return 0;
        }
        int32_t rc = 0;
        @try {
            [enc copyFromBuffer:src
                   sourceOffset:(NSUInteger)src_off
                       toBuffer:dst
              destinationOffset:(NSUInteger)dst_off
                           size:(NSUInteger)size];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_fill_buf(
    aspf_mtl_t enc_h, aspf_mtl_t buf_h, uint64_t offset, uint64_t len, uint8_t value
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
        if (enc == nil || buf == nil || len == 0 || (offset & 3u) != 0 || (len & 3u) != 0) {
            return -1;
        }
        uint64_t blen = (uint64_t)[buf length];
        if (offset > blen || len > blen - offset) {
            return -1;
        }
        int32_t rc = 0;
        @try {
            [enc fillBuffer:buf range:NSMakeRange((NSUInteger)offset, (NSUInteger)len) value:value];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

static BOOL aspf_validate_tex_buf_copy(
    id<MTLTexture> tex, uint32_t slice, uint32_t level,
    uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint64_t buf_len, uint64_t buf_off, uint64_t bpr, uint64_t bpi, uint32_t blit_options
) {
    if (tex == nil || w == 0u || h == 0u || d == 0u || blit_options > 7u || (blit_options & 3u) == 3u) {
        return NO;
    }
    // PVRTC formats are absent from aspf_pixel_format_geom; reject row-linear PVRTC fail-closed.
    if ((blit_options & 4u) != 0u) {
        return NO;
    }
    if (tex.storageMode == MTLStorageModeMemoryless || tex.sampleCount > 1u) {
        return NO;
    }
    if (!aspf_tex_region_in_bounds(tex, slice, level, x, y, z, w, h, d)) {
        return NO;
    }
    uint32_t bw = 1u, bh = 1u, bpb = 0u;
    if (!aspf_pixel_format_geom(tex.pixelFormat, &bw, &bh, &bpb)) {
        return NO;
    }
    uint32_t fmt = (uint32_t)tex.pixelFormat;
    uint32_t ds_opt = blit_options & 3u;
    if (fmt == 255u || fmt == 260u) {
        // Combined depth/stencil transfers require selecting exactly one plane (D=4 B, S=1 B).
        if (ds_opt == 1u) {
            bpb = 4u;
        } else if (ds_opt == 2u) {
            bpb = 1u;
        } else {
            return NO;
        }
    } else if (ds_opt != 0u) {
        return NO;
    }
    if ((x % bw) != 0u || (y % bh) != 0u) {
        return NO;
    }
    uint64_t cols = ((uint64_t)w + (uint64_t)(bw - 1u)) / (uint64_t)bw;
    uint64_t rows = ((uint64_t)h + (uint64_t)(bh - 1u)) / (uint64_t)bh;
    uint64_t row_bytes = 0u;
    if (__builtin_mul_overflow(cols, (uint64_t)bpb, &row_bytes)) {
        return NO;
    }
    if ((bpr != 0u && bpr < row_bytes) || ((rows > 1u || d > 1u) && bpr < row_bytes)) {
        return NO;
    }
    if (d > 1u) {
        uint64_t min_bpi = 0u;
        if (__builtin_mul_overflow(rows, bpr, &min_bpi) || bpi < min_bpi) {
            return NO;
        }
    }
    uint64_t t_depth = 0u;
    uint64_t t_rows = 0u;
    uint64_t required = 0u;
    uint64_t end = 0u;
    if (__builtin_mul_overflow((uint64_t)(d - 1u), bpi, &t_depth) ||
        __builtin_mul_overflow(rows - 1u, bpr, &t_rows) ||
        __builtin_add_overflow(t_depth, t_rows, &required) ||
        __builtin_add_overflow(required, row_bytes, &required) ||
        __builtin_add_overflow(buf_off, required, &end) ||
        end > buf_len) {
        return NO;
    }
    return YES;
}

int32_t aspf_mtl4_compute_enc_copy_buf_to_tex(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint64_t src_off, uint64_t src_bpr, uint64_t src_bpi,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst_h, uint32_t dst_slice, uint32_t dst_level,
    uint32_t dst_x, uint32_t dst_y, uint32_t dst_z, uint32_t blit_options
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLBuffer> src = (id<MTLBuffer>)aspf_unwrap(src_h);
        id<MTLTexture> dst = (id<MTLTexture>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil) {
            return -1;
        }
        if (!aspf_validate_tex_buf_copy(
                dst, dst_slice, dst_level, dst_x, dst_y, dst_z, w, h, d,
                (uint64_t)[src length], src_off, src_bpr, src_bpi, blit_options)) {
            return -1;
        }
        MTLSize sz = MTLSizeMake((NSUInteger)w, (NSUInteger)h, (NSUInteger)d);
        MTLOrigin org = MTLOriginMake((NSUInteger)dst_x, (NSUInteger)dst_y, (NSUInteger)dst_z);
        int32_t rc = 0;
        @try {
            if (blit_options != 0) {
                [enc copyFromBuffer:src
                       sourceOffset:(NSUInteger)src_off
                  sourceBytesPerRow:(NSUInteger)src_bpr
                sourceBytesPerImage:(NSUInteger)src_bpi
                         sourceSize:sz
                          toTexture:dst
                   destinationSlice:(NSUInteger)dst_slice
                   destinationLevel:(NSUInteger)dst_level
                  destinationOrigin:org
                            options:(MTLBlitOption)(NSUInteger)blit_options];
            } else {
                [enc copyFromBuffer:src
                       sourceOffset:(NSUInteger)src_off
                  sourceBytesPerRow:(NSUInteger)src_bpr
                sourceBytesPerImage:(NSUInteger)src_bpi
                         sourceSize:sz
                          toTexture:dst
                   destinationSlice:(NSUInteger)dst_slice
                   destinationLevel:(NSUInteger)dst_level
                  destinationOrigin:org];
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex_to_buf(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint32_t src_slice, uint32_t src_level,
    uint32_t src_x, uint32_t src_y, uint32_t src_z,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst_h, uint64_t dst_off, uint64_t dst_bpr, uint64_t dst_bpi, uint32_t blit_options
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> src = (id<MTLTexture>)aspf_unwrap(src_h);
        id<MTLBuffer> dst = (id<MTLBuffer>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil) {
            return -1;
        }
        if (!aspf_validate_tex_buf_copy(
                src, src_slice, src_level, src_x, src_y, src_z, w, h, d,
                (uint64_t)[dst length], dst_off, dst_bpr, dst_bpi, blit_options)) {
            return -1;
        }
        MTLOrigin org = MTLOriginMake((NSUInteger)src_x, (NSUInteger)src_y, (NSUInteger)src_z);
        MTLSize sz = MTLSizeMake((NSUInteger)w, (NSUInteger)h, (NSUInteger)d);
        int32_t rc = 0;
        @try {
            if (blit_options != 0) {
                [enc copyFromTexture:src
                         sourceSlice:(NSUInteger)src_slice
                         sourceLevel:(NSUInteger)src_level
                        sourceOrigin:org
                          sourceSize:sz
                            toBuffer:dst
                   destinationOffset:(NSUInteger)dst_off
              destinationBytesPerRow:(NSUInteger)dst_bpr
            destinationBytesPerImage:(NSUInteger)dst_bpi
                             options:(MTLBlitOption)(NSUInteger)blit_options];
            } else {
                [enc copyFromTexture:src
                         sourceSlice:(NSUInteger)src_slice
                         sourceLevel:(NSUInteger)src_level
                        sourceOrigin:org
                          sourceSize:sz
                            toBuffer:dst
                   destinationOffset:(NSUInteger)dst_off
              destinationBytesPerRow:(NSUInteger)dst_bpr
            destinationBytesPerImage:(NSUInteger)dst_bpi];
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex(
    aspf_mtl_t enc_h,
    aspf_mtl_t src_h, uint32_t src_slice, uint32_t src_level, uint32_t src_x, uint32_t src_y, uint32_t src_z,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst_h, uint32_t dst_slice, uint32_t dst_level, uint32_t dst_x, uint32_t dst_y, uint32_t dst_z
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> src = (id<MTLTexture>)aspf_unwrap(src_h);
        id<MTLTexture> dst = (id<MTLTexture>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil || w == 0 || h == 0 || d == 0) {
            return -1;
        }
        if (!aspf_tex_region_in_bounds(src, src_slice, src_level, src_x, src_y, src_z, w, h, d) ||
            !aspf_tex_region_in_bounds(dst, dst_slice, dst_level, dst_x, dst_y, dst_z, w, h, d)) {
            return -1;
        }
        int32_t rc = 0;
        @try {
            [enc copyFromTexture:src
                     sourceSlice:(NSUInteger)src_slice
                     sourceLevel:(NSUInteger)src_level
                    sourceOrigin:MTLOriginMake((NSUInteger)src_x, (NSUInteger)src_y, (NSUInteger)src_z)
                      sourceSize:MTLSizeMake((NSUInteger)w, (NSUInteger)h, (NSUInteger)d)
                       toTexture:dst
                destinationSlice:(NSUInteger)dst_slice
                destinationLevel:(NSUInteger)dst_level
               destinationOrigin:MTLOriginMake((NSUInteger)dst_x, (NSUInteger)dst_y, (NSUInteger)dst_z)];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex_whole(aspf_mtl_t enc_h, aspf_mtl_t src_h, aspf_mtl_t dst_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> src = (id<MTLTexture>)aspf_unwrap(src_h);
        id<MTLTexture> dst = (id<MTLTexture>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil) {
            return -1;
        }
        int32_t rc = 0;
        @try {
            [enc copyFromTexture:src toTexture:dst];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex_slices(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint32_t src_slice, uint32_t src_level,
    aspf_mtl_t dst_h, uint32_t dst_slice, uint32_t dst_level,
    uint32_t slice_count, uint32_t level_count
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> src = (id<MTLTexture>)aspf_unwrap(src_h);
        id<MTLTexture> dst = (id<MTLTexture>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil || slice_count == 0 || level_count == 0) {
            return -1;
        }
        if ((uint64_t)src_slice + (uint64_t)slice_count > aspf_tex_slice_count(src) ||
            (uint64_t)dst_slice + (uint64_t)slice_count > aspf_tex_slice_count(dst) ||
            (uint64_t)src_level + (uint64_t)level_count > (uint64_t)[src mipmapLevelCount] ||
            (uint64_t)dst_level + (uint64_t)level_count > (uint64_t)[dst mipmapLevelCount]) {
            return -1;
        }
        int32_t rc = 0;
        @try {
            [enc copyFromTexture:src
                     sourceSlice:(NSUInteger)src_slice
                     sourceLevel:(NSUInteger)src_level
                       toTexture:dst
                destinationSlice:(NSUInteger)dst_slice
                destinationLevel:(NSUInteger)dst_level
                      sliceCount:(NSUInteger)slice_count
                      levelCount:(NSUInteger)level_count];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_gen_mipmaps(aspf_mtl_t enc_h, aspf_mtl_t tex_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (enc == nil || tex == nil || [tex mipmapLevelCount] <= 1) {
            return -1;
        }
        int32_t rc = 0;
        @try {
            [enc generateMipmapsForTexture:tex];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_compute_enc_optimize_tex_gpu(aspf_mtl_t enc_h, aspf_mtl_t tex_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (enc == nil || tex == nil) {
            return -1;
        }
        int32_t rc = 0;
        @try {
            [enc optimizeContentsForGPUAccess:tex];
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return -1;
}

// ---------------------------------------------------------------------------
// v2: CAMetalLayer & CAMetalDrawable (3)
// ---------------------------------------------------------------------------
int32_t aspf_mtl_layer_get_metrics(aspf_mtl_t layer_h, aspf_mtl_layer_metrics_t *out) {
    if (out == NULL) {
        return -1;
    }
    memset(out, 0, sizeof(*out));
    CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
    if (layer == nil) {
        return -1;
    }
    @autoreleasepool {
        int32_t rc = -1;
        @try {
            CGSize ds = [layer drawableSize];
            CGRect b = [layer bounds];
            CGFloat sc = [layer contentsScale];
            out->drawable_w = (double)ds.width;
            out->drawable_h = (double)ds.height;
            out->bounds_w = (double)b.size.width;
            out->bounds_h = (double)b.size.height;
            out->contents_scale = (double)sc;
            rc = 0;
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        return rc;
    }
}

int32_t aspf_mtl_layer_set_colorspace(aspf_mtl_t layer_h, uint32_t colorspace_id, int32_t wants_edr) {
    CAMetalLayer *layer = (CAMetalLayer *)aspf_unwrap(layer_h);
    if (layer == nil || colorspace_id > 5u) {
        return -1;
    }
    @autoreleasepool {
        CFStringRef cs_name = NULL;
        switch (colorspace_id) {
            case 0u: cs_name = NULL; break;
            case 1u: cs_name = kCGColorSpaceSRGB; break;
            case 2u: cs_name = kCGColorSpaceExtendedLinearSRGB; break;
            case 3u: cs_name = kCGColorSpaceITUR_2020; break;
            case 4u: cs_name = kCGColorSpaceITUR_2100_PQ; break;
            case 5u: cs_name = kCGColorSpaceITUR_2100_HLG; break;
            default: return -1;
        }
        CGColorSpaceRef cs = NULL;
        if (cs_name != NULL) {
            cs = CGColorSpaceCreateWithName(cs_name);
            if (cs == NULL) {
                return -1;
            }
        }
        int32_t rc = -1;
        @try {
            layer.colorspace = cs;
            if (wants_edr >= 0) {
                BOOL edr_ok = NO;
#if TARGET_OS_OSX
                if ([layer respondsToSelector:@selector(setWantsExtendedDynamicRangeContent:)]) {
                    layer.wantsExtendedDynamicRangeContent = wants_edr != 0;
                    edr_ok = YES;
                }
#else
                if (@available(iOS 16.0, *)) {
                    if ([layer respondsToSelector:@selector(setWantsExtendedDynamicRangeContent:)]) {
                        layer.wantsExtendedDynamicRangeContent = wants_edr != 0;
                        edr_ok = YES;
                    }
                }
#endif
                if (!edr_ok && wants_edr > 0) {
                    rc = -1;
                } else {
                    rc = 0;
                }
            } else {
                rc = 0;
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = -1;
        }
        if (cs != NULL) {
            CGColorSpaceRelease(cs);
        }
        return rc;
    }
}

void aspf_mtl_drawable_present_min_dur(aspf_mtl_t drawable_h, double min_duration_secs) {
    id<MTLDrawable> drawable = (id<MTLDrawable>)aspf_unwrap(drawable_h);
    if (drawable == nil) {
        return;
    }
    AspfQueueAsyncState *st = (AspfQueueAsyncState *)objc_getAssociatedObject(drawable, &kAspfDrawableQueueKey);
    if (st != nil) {
        objc_setAssociatedObject(drawable, &kAspfDrawableQueueKey, nil, OBJC_ASSOCIATION_RETAIN);
        if (atomic_load_explicit(&st->pending, memory_order_acquire) != 0u) {
            atomic_fetch_add_explicit(&st->pending, 1u, memory_order_acq_rel);
            dispatch_async(st->dq, ^{
                @autoreleasepool {
                    @try {
                        if (isfinite(min_duration_secs) && min_duration_secs > 0.0) {
                            [drawable presentAfterMinimumDuration:(CFTimeInterval)min_duration_secs];
                        } else {
                            [drawable present];
                        }
                    } @catch (NSException *ex) {
                        (void)ex;
                    }
                }
                atomic_fetch_sub_explicit(&st->pending, 1u, memory_order_release);
            });
            return;
        }
    }
    @try {
        if (isfinite(min_duration_secs) && min_duration_secs > 0.0) {
            [drawable presentAfterMinimumDuration:(CFTimeInterval)min_duration_secs];
        } else {
            [drawable present];
        }
    } @catch (NSException *ex) {
        (void)ex;
    }
}


// ---------------------------------------------------------------------------
// v3 ABI layout assertions (16 zero-pad structs + Metal mirror assertions)
// ---------------------------------------------------------------------------
_Static_assert(sizeof(aspf_mtl_vtx_layout_v3_t) == 24 && _Alignof(aspf_mtl_vtx_layout_v3_t) == 8, "aspf_mtl_vtx_layout_v3_t layout");
_Static_assert(sizeof(aspf_mtl_icb_desc_t) == 40 && _Alignof(aspf_mtl_icb_desc_t) == 4, "aspf_mtl_icb_desc_t layout");
_Static_assert(sizeof(aspf_mtl_as_sizes_t) == 24 && _Alignof(aspf_mtl_as_sizes_t) == 8, "aspf_mtl_as_sizes_t layout");
_Static_assert(sizeof(aspf_mtl4_as_geom_desc_t) == 112 && _Alignof(aspf_mtl4_as_geom_desc_t) == 8, "aspf_mtl4_as_geom_desc_t layout");
_Static_assert(sizeof(aspf_mtl4_as_instance_desc_t) == 40 && _Alignof(aspf_mtl4_as_instance_desc_t) == 8, "aspf_mtl4_as_instance_desc_t layout");
_Static_assert(sizeof(aspf_mtl4_dispatch_rays_desc_t) == 64 && _Alignof(aspf_mtl4_dispatch_rays_desc_t) == 8, "aspf_mtl4_dispatch_rays_desc_t layout");
_Static_assert(sizeof(aspf_mtl4_mesh_pso_opts_t) == 80 && _Alignof(aspf_mtl4_mesh_pso_opts_t) == 4, "aspf_mtl4_mesh_pso_opts_t layout");
_Static_assert(sizeof(aspf_mtl4fx_temporal_desc_t) == 48 && _Alignof(aspf_mtl4fx_temporal_desc_t) == 4, "aspf_mtl4fx_temporal_desc_t layout");
_Static_assert(sizeof(aspf_mtl4fx_temporal_encode_t) == 88 && _Alignof(aspf_mtl4fx_temporal_encode_t) == 8, "aspf_mtl4fx_temporal_encode_t layout");
_Static_assert(sizeof(aspf_mtl4fx_temporal_usages_t) == 24 && _Alignof(aspf_mtl4fx_temporal_usages_t) == 4, "aspf_mtl4fx_temporal_usages_t layout");
_Static_assert(sizeof(aspf_mtl4fx_denoised_desc_t) == 68 && _Alignof(aspf_mtl4fx_denoised_desc_t) == 4, "aspf_mtl4fx_denoised_desc_t layout");
_Static_assert(sizeof(aspf_mtl4fx_denoised_encode_t) == 264 && _Alignof(aspf_mtl4fx_denoised_encode_t) == 8, "aspf_mtl4fx_denoised_encode_t layout");
_Static_assert(sizeof(aspf_mtl4fx_denoised_usages_t) == 52 && _Alignof(aspf_mtl4fx_denoised_usages_t) == 4, "aspf_mtl4fx_denoised_usages_t layout");
_Static_assert(sizeof(aspf_mtl4fx_frame_interp_desc_t) == 48 && _Alignof(aspf_mtl4fx_frame_interp_desc_t) == 8, "aspf_mtl4fx_frame_interp_desc_t layout");
_Static_assert(sizeof(aspf_mtl4fx_frame_interp_encode_t) == 232 && _Alignof(aspf_mtl4fx_frame_interp_encode_t) == 8, "aspf_mtl4fx_frame_interp_encode_t layout");
_Static_assert(sizeof(aspf_mtl4fx_frame_interp_usages_t) == 24 && _Alignof(aspf_mtl4fx_frame_interp_usages_t) == 4, "aspf_mtl4fx_frame_interp_usages_t layout");
_Static_assert(sizeof(NSUInteger) == 8, "64-bit NSUInteger required for v3 ABI");
ASPF_MTL_AVAIL_PUSH
_Static_assert(sizeof(MTL4TimestampHeapEntry) == 8, "MTL4TimestampHeapEntry size");
ASPF_MTL_AVAIL_POP
#if __has_include(<MetalFX/MetalFX.h>)
_Static_assert(sizeof(simd_float4x4) == 64, "simd_float4x4 size");
#endif

// ---------------------------------------------------------------------------
// v3: Internal helpers
// ---------------------------------------------------------------------------
static inline BOOL aspf_u64_range_fits(uint64_t addr, uint64_t len) {
    return len <= UINT64_MAX - addr;
}

static inline BOOL aspf_u64_span_fits(uint32_t start, uint32_t count, uint64_t total) {
    return (uint64_t)start <= total && (uint64_t)count <= total - (uint64_t)start;
}

static inline BOOL aspf_strided_fits(uint64_t buf_len, uint64_t count, uint64_t stride, uint64_t elem_size) {
    if (count == 0u) {
        return YES;
    }
    uint64_t eff = stride != 0u ? stride : elem_size;
    if (eff < elem_size) {
        return NO;
    }
    uint64_t steps = count - 1u;
    if (steps > 0u && eff > (UINT64_MAX - elem_size) / steps) {
        return NO;
    }
    return buf_len >= steps * eff + elem_size;
}

static inline BOOL aspf_floats_finite(const float *p, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        if (!isfinite(p[i])) {
            return NO;
        }
    }
    return YES;
}

static aspf_mtl_t aspf_owning_device_common(aspf_mtl_t h) {
    if (h == 0u || (h & 7u) != 0u) {
        return 0u;
    }
    @autoreleasepool {
        id obj = aspf_unwrap(h);
        id<MTLDevice> dev = nil;
        if (obj == nil) {
            return 0u;
        }
        @try {
            dev = (id<MTLDevice>)objc_getAssociatedObject(obj, &kAspfOwningDeviceKey);
            if (dev == nil && ASPF_RESPONDS(obj, device)) {
                dev = ((id<MTLDevice> (*)(id, SEL))objc_msgSend)(obj, @selector(device));
            }
        } @catch (NSException *ex) {
            (void)ex;
            dev = nil;
        }
        return aspf_wrap(dev);
    }
}

// ---------------------------------------------------------------------------
// v3: Owning-device getters (4)
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_queue_owning_device(aspf_mtl_t q) {
    return aspf_owning_device_common(q);
}

aspf_mtl_t aspf_mtl4_allocator_owning_device(aspf_mtl_t alloc) {
    return aspf_owning_device_common(alloc);
}

aspf_mtl_t aspf_mtl4_cb_owning_device(aspf_mtl_t cb) {
    return aspf_owning_device_common(cb);
}

aspf_mtl_t aspf_mtl_event_owning_device(aspf_mtl_t ev) {
    return aspf_owning_device_common(ev);
}

// ---------------------------------------------------------------------------
// v3: ArgumentTable generic resource binding
// ---------------------------------------------------------------------------
int32_t aspf_mtl4_arg_table_set_resource(aspf_mtl_t tbl_h, uint64_t resource_id, uint32_t buffer_index) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl == nil || buffer_index == UINT32_MAX) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(tbl, setResource:atBufferIndex:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [tbl setResource:aspf_resource_id_from_u64(resource_id) atBufferIndex:(NSUInteger)buffer_index];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

// ---------------------------------------------------------------------------
// v3: Indirect draw/dispatch & ICB
// ---------------------------------------------------------------------------
int32_t aspf_mtl4_render_enc_draw_indirect(aspf_mtl_t enc_h, uint32_t prim_type, uint64_t indirect_gpu_addr) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || prim_type > 4u || indirect_gpu_addr == 0u || (indirect_gpu_addr & 3u) != 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, drawPrimitives:indirectBuffer:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc drawPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                 indirectBuffer:(MTLGPUAddress)indirect_gpu_addr];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_render_enc_draw_indexed_indirect(
    aspf_mtl_t enc_h, uint32_t prim_type, uint32_t index_type,
    uint64_t index_gpu_addr, uint64_t index_len, uint64_t indirect_gpu_addr
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || prim_type > 4u || index_type > 1u ||
            index_gpu_addr == 0u || indirect_gpu_addr == 0u || (indirect_gpu_addr & 3u) != 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        uint64_t idx_align = index_type == 0u ? 2u : 4u;
        if ((index_gpu_addr & (idx_align - 1u)) != 0u ||
            (index_len & (idx_align - 1u)) != 0u ||
            !aspf_u64_range_fits(index_gpu_addr, index_len)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, drawIndexedPrimitives:indexType:indexBuffer:indexBufferLength:indirectBuffer:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc drawIndexedPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                             indexType:(MTLIndexType)(NSUInteger)index_type
                           indexBuffer:(MTLGPUAddress)index_gpu_addr
                     indexBufferLength:(NSUInteger)index_len
                        indirectBuffer:(MTLGPUAddress)indirect_gpu_addr];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_dispatch_indirect(
    aspf_mtl_t enc_h, uint64_t indirect_gpu_addr, uint32_t tx, uint32_t ty, uint32_t tz
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || indirect_gpu_addr == 0u || (indirect_gpu_addr & 3u) != 0u ||
            tx == 0u || ty == 0u || tz == 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, dispatchThreadgroupsWithIndirectBuffer:threadsPerThreadgroup:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc dispatchThreadgroupsWithIndirectBuffer:(MTLGPUAddress)indirect_gpu_addr
                                  threadsPerThreadgroup:MTLSizeMake((NSUInteger)tx, (NSUInteger)ty, (NSUInteger)tz)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_icb_new(
    aspf_mtl_t dev_h, const aspf_mtl_icb_desc_t *desc,
    uint32_t max_command_count, uint32_t resource_options,
    const char *label, aspf_mtl_t *out_icb, char *err, uint32_t err_cap
) {
    if (out_icb != NULL) {
        *out_icb = 0u;
    }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (out_icb == NULL || dev == nil || desc == NULL || max_command_count == 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid indirect command buffer arguments");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (desc->command_types == 0u || (desc->command_types & ~0x1EFu) != 0u ||
        (desc->flags & ~0x7FFu) != 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLIndirectCommandBufferDescriptor command_types or flags");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (desc->max_vertex_buf_binds > 31u || desc->max_fragment_buf_binds > 31u ||
        desc->max_kernel_buf_binds > 31u || desc->max_kernel_tg_mem_binds > 31u ||
        desc->max_object_buf_binds > 31u || desc->max_mesh_buf_binds > 31u ||
        desc->max_object_tg_mem_binds > 31u) {
        aspf_write_err_cstr(err, err_cap, "ICB bind count exceeds 31");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (aspf_options_storage_mode(resource_options) == MTLStorageModeMemoryless) {
        aspf_write_err_cstr(err, err_cap, "MTLIndirectCommandBuffer does not support memoryless storage");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (![dev respondsToSelector:@selector(newIndirectCommandBufferWithDescriptor:maxCommandCount:options:)]) {
        aspf_write_err_cstr(err, err_cap, "newIndirectCommandBufferWithDescriptor: unavailable");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        MTLIndirectCommandBufferDescriptor *d = nil;
        NSString *ns_label = nil;
        id<MTLIndirectCommandBuffer> icb = nil;
        int32_t rc = ASPF_M4_ERR_FAILED;
        BOOL ready = YES;
        @try {
            d = [MTLIndirectCommandBufferDescriptor new];
            if (d == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLIndirectCommandBufferDescriptor allocation failed");
                ready = NO;
            }
            if (ready) {
                d.commandTypes = (MTLIndirectCommandType)(NSUInteger)desc->command_types;
                d.inheritPipelineState = (desc->flags & (1u << 0)) != 0u;
                d.inheritBuffers = (desc->flags & (1u << 1)) != 0u;
                if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
                    if ([d respondsToSelector:@selector(setInheritDepthStencilState:)]) {
                        d.inheritDepthStencilState = (desc->flags & (1u << 2)) != 0u;
                    }
                    if ([d respondsToSelector:@selector(setInheritDepthBias:)]) {
                        d.inheritDepthBias = (desc->flags & (1u << 3)) != 0u;
                    }
                    if ([d respondsToSelector:@selector(setInheritDepthClipMode:)]) {
                        d.inheritDepthClipMode = (desc->flags & (1u << 4)) != 0u;
                    }
                    if ([d respondsToSelector:@selector(setInheritCullMode:)]) {
                        d.inheritCullMode = (desc->flags & (1u << 5)) != 0u;
                    }
                    if ([d respondsToSelector:@selector(setInheritFrontFacingWinding:)]) {
                        d.inheritFrontFacingWinding = (desc->flags & (1u << 6)) != 0u;
                    }
                    if ([d respondsToSelector:@selector(setInheritTriangleFillMode:)]) {
                        d.inheritTriangleFillMode = (desc->flags & (1u << 7)) != 0u;
                    }
                    if ([d respondsToSelector:@selector(setSupportColorAttachmentMapping:)]) {
                        d.supportColorAttachmentMapping = (desc->flags & (1u << 10)) != 0u;
                    }
                ASPF_MTL_AVAIL_POP } else if ((desc->flags & (1u << 10)) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "ICB supportColorAttachmentMapping requires macOS 26.0+");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready) {
                d.maxVertexBufferBindCount = (NSUInteger)desc->max_vertex_buf_binds;
                d.maxFragmentBufferBindCount = (NSUInteger)desc->max_fragment_buf_binds;
                d.maxKernelBufferBindCount = (NSUInteger)desc->max_kernel_buf_binds;
                if ([d respondsToSelector:@selector(setMaxKernelThreadgroupMemoryBindCount:)]) {
                    d.maxKernelThreadgroupMemoryBindCount = (NSUInteger)desc->max_kernel_tg_mem_binds;
                } else if (desc->max_kernel_tg_mem_binds != 0u) {
                    aspf_write_err_cstr(err, err_cap, "setMaxKernelThreadgroupMemoryBindCount: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready && desc->max_object_buf_binds != 0u) {
                if ([d respondsToSelector:@selector(setMaxObjectBufferBindCount:)]) {
                    d.maxObjectBufferBindCount = (NSUInteger)desc->max_object_buf_binds;
                } else {
                    aspf_write_err_cstr(err, err_cap, "setMaxObjectBufferBindCount: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready && desc->max_mesh_buf_binds != 0u) {
                if ([d respondsToSelector:@selector(setMaxMeshBufferBindCount:)]) {
                    d.maxMeshBufferBindCount = (NSUInteger)desc->max_mesh_buf_binds;
                } else {
                    aspf_write_err_cstr(err, err_cap, "setMaxMeshBufferBindCount: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready && desc->max_object_tg_mem_binds != 0u) {
                if ([d respondsToSelector:@selector(setMaxObjectThreadgroupMemoryBindCount:)]) {
                    d.maxObjectThreadgroupMemoryBindCount = (NSUInteger)desc->max_object_tg_mem_binds;
                } else {
                    aspf_write_err_cstr(err, err_cap, "setMaxObjectThreadgroupMemoryBindCount: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready) {
                if ([d respondsToSelector:@selector(setSupportRayTracing:)]) {
                    d.supportRayTracing = (desc->flags & (1u << 8)) != 0u;
                } else if ((desc->flags & (1u << 8)) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "ICB setSupportRayTracing: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready) {
                if ([d respondsToSelector:@selector(setSupportDynamicAttributeStride:)]) {
                    d.supportDynamicAttributeStride = (desc->flags & (1u << 9)) != 0u;
                } else if ((desc->flags & (1u << 9)) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "ICB setSupportDynamicAttributeStride: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
            }
            if (ready) {
                icb = [dev newIndirectCommandBufferWithDescriptor:d
                                                  maxCommandCount:(NSUInteger)max_command_count
                                                          options:(MTLResourceOptions)(NSUInteger)resource_options];
                if (icb == nil) {
                    aspf_write_err_cstr(err, err_cap, "newIndirectCommandBufferWithDescriptor returned nil");
                    rc = ASPF_M4_ERR_FAILED;
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        icb.label = ns_label;
                    }
                    rc = ASPF_M4_ERR_OK;
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newIndirectCommandBufferWithDescriptor");
            icb = nil;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (rc == ASPF_M4_ERR_OK && icb != nil) {
            *out_icb = aspf_wrap(icb);
        }
        return rc;
    }
}

uint64_t aspf_mtl_icb_size(aspf_mtl_t icb_h) {
    id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
    return icb != nil ? (uint64_t)[icb size] : 0u;
}

uint64_t aspf_mtl_icb_gpu_resource_id(aspf_mtl_t icb_h) {
    id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
    return (icb != nil && ASPF_RESPONDS(icb, gpuResourceID)) ? [icb gpuResourceID]._impl : 0u;
}

int32_t aspf_mtl_icb_reset_range(aspf_mtl_t icb_h, uint32_t start, uint32_t count) {
    id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
    if (icb == nil) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (aspf_storage_cpu_inaccessible([icb storageMode])) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (!aspf_u64_span_fits(start, count, (uint64_t)[icb size])) {
        return ASPF_M4_ERR_OUT_OF_BOUNDS;
    }
    if (count == 0u) {
        return ASPF_M4_ERR_OK;
    }
    int32_t rc = ASPF_M4_ERR_FAILED;
    @try {
        [icb resetWithRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)];
        rc = ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        rc = ASPF_M4_ERR_FAILED;
    }
    return rc;
}

int32_t aspf_mtl4_compute_enc_reset_icb(aspf_mtl_t enc_h, aspf_mtl_t icb_h, uint32_t start, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
        if (enc == nil || icb == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_u64_span_fits(start, count, (uint64_t)[icb size])) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (count == 0u) {
            return ASPF_M4_ERR_OK;
        }
        if (!ASPF_RESPONDS(enc, resetCommandsInBuffer:withRange:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc resetCommandsInBuffer:icb withRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_render_enc_exec_icb(aspf_mtl_t enc_h, aspf_mtl_t icb_h, uint32_t start, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
        if (enc == nil || icb == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_u64_span_fits(start, count, (uint64_t)[icb size])) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (count == 0u) {
            return ASPF_M4_ERR_OK;
        }
        if (!ASPF_RESPONDS(enc, executeCommandsInBuffer:withRange:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc executeCommandsInBuffer:icb withRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_exec_icb(aspf_mtl_t enc_h, aspf_mtl_t icb_h, uint32_t start, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
        if (enc == nil || icb == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_u64_span_fits(start, count, (uint64_t)[icb size])) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (count == 0u) {
            return ASPF_M4_ERR_OK;
        }
        if (!ASPF_RESPONDS(enc, executeCommandsInBuffer:withRange:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc executeCommandsInBuffer:icb withRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

// ---------------------------------------------------------------------------
// v3: Counter heaps / GPU timestamps
// ---------------------------------------------------------------------------
uint64_t aspf_mtl_device_counter_heap_entry_size(aspf_mtl_t dev_h, uint32_t heap_type) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || heap_type != (uint32_t)MTL4CounterHeapTypeTimestamp ||
            !ASPF_RESPONDS(dev, sizeOfCounterHeapEntry:)) {
            return 0u;
        }
        return (uint64_t)[dev sizeOfCounterHeapEntry:MTL4CounterHeapTypeTimestamp];
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

int32_t aspf_mtl4_counter_heap_new(
    aspf_mtl_t dev_h, uint32_t heap_type, uint32_t count, const char *label,
    aspf_mtl_t *out_heap, char *err, uint32_t err_cap
) {
    if (out_heap != NULL) {
        *out_heap = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (out_heap == NULL || dev == nil || count == 0u ||
            heap_type == (uint32_t)MTL4CounterHeapTypeInvalid) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4CounterHeap arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (heap_type != (uint32_t)MTL4CounterHeapTypeTimestamp) {
            aspf_write_err_cstr(err, err_cap, "unsupported MTL4CounterHeapType (SDK only defines Invalid=0 and Timestamp=1)");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        if (![dev respondsToSelector:@selector(newCounterHeapWithDescriptor:error:)]) {
            aspf_write_err_cstr(err, err_cap, "newCounterHeapWithDescriptor:error: unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            MTL4CounterHeapDescriptor *desc = nil;
            NSString *ns_label = nil;
            NSError *ns_err = nil;
            id<MTL4CounterHeap> heap = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                desc = [MTL4CounterHeapDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4CounterHeapDescriptor allocation failed");
                } else {
                    desc.type = MTL4CounterHeapTypeTimestamp;
                    desc.count = (NSUInteger)count;
                    heap = [dev newCounterHeapWithDescriptor:desc error:&ns_err];
                    if (heap == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newCounterHeapWithDescriptor failed");
                    } else {
                        ns_label = aspf_nsstr_opt(label);
                        if (ns_label != nil) {
                            heap.label = ns_label;
                        }
                        rc = ASPF_M4_ERR_OK;
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newCounterHeapWithDescriptor");
                heap = nil;
                rc = ASPF_M4_ERR_FAILED;
            }
            if (rc == ASPF_M4_ERR_OK && heap != nil) {
                *out_heap = aspf_wrap(heap);
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4CounterHeap requires macOS 26.0 / iOS 26.0 or later");
    return ASPF_M4_ERR_UNSUPPORTED;
}

uint64_t aspf_mtl4_counter_heap_count(aspf_mtl_t heap_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        return heap != nil ? (uint64_t)[heap count] : 0u;
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

uint32_t aspf_mtl4_counter_heap_type(aspf_mtl_t heap_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        return heap != nil ? (uint32_t)[heap type] : 0u;
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

int32_t aspf_mtl4_counter_heap_invalidate_range(aspf_mtl_t heap_h, uint32_t start, uint32_t count) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        if (heap == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_u64_span_fits(start, count, (uint64_t)[heap count])) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (count == 0u) {
            return ASPF_M4_ERR_OK;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [heap invalidateCounterRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_cb_write_timestamp(aspf_mtl_t cb_h, aspf_mtl_t heap_h, uint32_t index) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        if (cb == nil || heap == nil || [heap type] != MTL4CounterHeapTypeTimestamp) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((uint64_t)index >= (uint64_t)[heap count]) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (!ASPF_RESPONDS(cb, writeTimestampIntoHeap:atIndex:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [cb writeTimestampIntoHeap:heap atIndex:(NSUInteger)index];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_render_enc_write_timestamp(
    aspf_mtl_t enc_h, uint32_t granularity, uint32_t after_stage, aspf_mtl_t heap_h, uint32_t index
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        if (enc == nil || heap == nil || granularity > 1u ||
            after_stage == 0u || (after_stage & ~0x1Fu) != 0u ||
            [heap type] != MTL4CounterHeapTypeTimestamp) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((uint64_t)index >= (uint64_t)[heap count]) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (!ASPF_RESPONDS(enc, writeTimestampWithGranularity:afterStage:intoHeap:atIndex:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc writeTimestampWithGranularity:(MTL4TimestampGranularity)(NSInteger)granularity
                                    afterStage:(MTLRenderStages)(NSUInteger)after_stage
                                      intoHeap:heap
                                       atIndex:(NSUInteger)index];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_write_timestamp(
    aspf_mtl_t enc_h, uint32_t granularity, aspf_mtl_t heap_h, uint32_t index
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        if (enc == nil || heap == nil || granularity > 1u ||
            [heap type] != MTL4CounterHeapTypeTimestamp) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((uint64_t)index >= (uint64_t)[heap count]) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (!ASPF_RESPONDS(enc, writeTimestampWithGranularity:intoHeap:atIndex:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc writeTimestampWithGranularity:(MTL4TimestampGranularity)(NSInteger)granularity
                                      intoHeap:heap
                                       atIndex:(NSUInteger)index];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_enc_write_timestamp(
    aspf_mtl_t enc_h, uint32_t granularity, uint32_t after_render_stage, aspf_mtl_t heap_h, uint32_t index
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id enc = aspf_unwrap(enc_h);
        if (enc == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (ASPF_RESPONDS(enc, writeTimestampWithGranularity:afterStage:intoHeap:atIndex:)) {
            return aspf_mtl4_render_enc_write_timestamp(enc_h, granularity, after_render_stage, heap_h, index);
        }
        if (ASPF_RESPONDS(enc, writeTimestampWithGranularity:intoHeap:atIndex:)) {
            return aspf_mtl4_compute_enc_write_timestamp(enc_h, granularity, heap_h, index);
        }
        return ASPF_M4_ERR_UNSUPPORTED;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_cb_resolve_counter_heap(
    aspf_mtl_t cb_h, aspf_mtl_t heap_h, uint32_t start, uint32_t count,
    uint64_t dst_gpu_addr, uint64_t dst_len,
    aspf_mtl_t wait_fence_opt, aspf_mtl_t update_fence_opt
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        if (cb == nil || heap == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_u64_span_fits(start, count, (uint64_t)[heap count])) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (count == 0u) {
            return (wait_fence_opt != 0u || update_fence_opt != 0u) ? ASPF_M4_ERR_INVALID_ARG : ASPF_M4_ERR_OK;
        }
        if (!aspf_handle_opt_valid(wait_fence_opt) || !aspf_handle_opt_valid(update_fence_opt)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (dst_gpu_addr == 0u || (dst_gpu_addr & 7u) != 0u || !aspf_u64_range_fits(dst_gpu_addr, dst_len)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(cb, resolveCounterHeap:withRange:intoBuffer:waitFence:updateFence:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            id<MTLDevice> dev = cb.device;
            id<MTLFence> wf = (id<MTLFence>)aspf_unwrap(wait_fence_opt);
            id<MTLFence> uf = (id<MTLFence>)aspf_unwrap(update_fence_opt);
            uint64_t entry_size = (dev != nil && ASPF_RESPONDS(dev, sizeOfCounterHeapEntry:))
                ? (uint64_t)[dev sizeOfCounterHeapEntry:[heap type]]
                : 0u;
            if (entry_size == 0u) {
                return ASPF_M4_ERR_INVALID_ARG;
            }
            if ((uint64_t)count > UINT64_MAX / entry_size || dst_len < (uint64_t)count * entry_size) {
                return ASPF_M4_ERR_OUT_OF_BOUNDS;
            }
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                [cb resolveCounterHeap:heap
                             withRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)
                            intoBuffer:MTL4BufferRangeMake((MTLGPUAddress)dst_gpu_addr, dst_len)
                             waitFence:wf
                           updateFence:uf];
                rc = ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                (void)ex;
                rc = ASPF_M4_ERR_FAILED;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_counter_heap_resolve_cpu(
    aspf_mtl_t heap_h, uint32_t start, uint32_t count,
    uint8_t *out_bytes, uint64_t out_cap, uint64_t *out_written
) {
    if (out_written != NULL) {
        *out_written = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CounterHeap> heap = (id<MTL4CounterHeap>)aspf_unwrap(heap_h);
        if (heap == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_u64_span_fits(start, count, (uint64_t)[heap count])) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (count == 0u) {
            return ASPF_M4_ERR_OK;
        }
        if (!ASPF_RESPONDS(heap, resolveCounterRange:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            NSData *data = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                data = [heap resolveCounterRange:NSMakeRange((NSUInteger)start, (NSUInteger)count)];
                if (data == nil) {
                    rc = ASPF_M4_ERR_FAILED;
                } else {
                    uint64_t len = (uint64_t)[data length];
                    if (out_written != NULL) {
                        *out_written = len;
                    }
                    if (len == 0u) {
                        rc = ASPF_M4_ERR_OK;
                    } else if (out_bytes == NULL || len > out_cap) {
                        rc = ASPF_M4_ERR_OUT_OF_BOUNDS;
                    } else {
                        memcpy(out_bytes, [data bytes], (size_t)len);
                        rc = ASPF_M4_ERR_OK;
                    }
                }
            } @catch (NSException *ex) {
                (void)ex;
                rc = ASPF_M4_ERR_FAILED;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_counter_heap_pipeline_statistics(
    aspf_mtl_t heap, uint32_t start, uint32_t count,
    uint8_t *out_bytes, uint64_t out_cap, uint64_t *out_written,
    char *err, uint32_t err_cap
) {
    (void)heap;
    (void)start;
    (void)count;
    (void)out_bytes;
    (void)out_cap;
    if (out_written != NULL) {
        *out_written = 0u;
    }
    aspf_write_err_cstr(
        err, err_cap,
        "MTL4CounterHeap pipeline statistics are unsupported in Metal 4 SDK (MTL4Counters.h defines only Invalid and Timestamp)"
    );
    return ASPF_M4_ERR_UNSUPPORTED;
}

// ---------------------------------------------------------------------------
// v3: Ray tracing & acceleration structures
// ---------------------------------------------------------------------------
int32_t aspf_mtl_device_supports_raytracing(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return (dev != nil && ASPF_RESPONDS(dev, supportsRaytracing) && [dev supportsRaytracing]) ? 1 : 0;
}

int32_t aspf_mtl_device_supports_raytracing_from_render(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    return (dev != nil && ASPF_RESPONDS(dev, supportsRaytracingFromRender) && [dev supportsRaytracingFromRender]) ? 1 : 0;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static BOOL aspf_mtl_attr_format_layout(uint32_t fmt, uint64_t *out_size, uint64_t *out_align) {
    uint64_t sz = 0u;
    uint64_t al = 0u;
    switch (fmt) {
        case (uint32_t)MTLAttributeFormatUChar:
        case (uint32_t)MTLAttributeFormatChar:
        case (uint32_t)MTLAttributeFormatUCharNormalized:
        case (uint32_t)MTLAttributeFormatCharNormalized:
            sz = 1u; al = 1u; break;
        case (uint32_t)MTLAttributeFormatUChar2:
        case (uint32_t)MTLAttributeFormatChar2:
        case (uint32_t)MTLAttributeFormatUChar2Normalized:
        case (uint32_t)MTLAttributeFormatChar2Normalized:
            sz = 2u; al = 1u; break;
        case (uint32_t)MTLAttributeFormatUChar3:
        case (uint32_t)MTLAttributeFormatChar3:
        case (uint32_t)MTLAttributeFormatUChar3Normalized:
        case (uint32_t)MTLAttributeFormatChar3Normalized:
            sz = 3u; al = 1u; break;
        case (uint32_t)MTLAttributeFormatUChar4:
        case (uint32_t)MTLAttributeFormatChar4:
        case (uint32_t)MTLAttributeFormatUChar4Normalized:
        case (uint32_t)MTLAttributeFormatChar4Normalized:
        case (uint32_t)MTLAttributeFormatUChar4Normalized_BGRA:
            sz = 4u; al = 1u; break;
        case (uint32_t)MTLAttributeFormatUShort:
        case (uint32_t)MTLAttributeFormatShort:
        case (uint32_t)MTLAttributeFormatUShortNormalized:
        case (uint32_t)MTLAttributeFormatShortNormalized:
        case (uint32_t)MTLAttributeFormatHalf:
            sz = 2u; al = 2u; break;
        case (uint32_t)MTLAttributeFormatUShort2:
        case (uint32_t)MTLAttributeFormatShort2:
        case (uint32_t)MTLAttributeFormatUShort2Normalized:
        case (uint32_t)MTLAttributeFormatShort2Normalized:
        case (uint32_t)MTLAttributeFormatHalf2:
            sz = 4u; al = 2u; break;
        case (uint32_t)MTLAttributeFormatUShort3:
        case (uint32_t)MTLAttributeFormatShort3:
        case (uint32_t)MTLAttributeFormatUShort3Normalized:
        case (uint32_t)MTLAttributeFormatShort3Normalized:
        case (uint32_t)MTLAttributeFormatHalf3:
            sz = 6u; al = 2u; break;
        case (uint32_t)MTLAttributeFormatUShort4:
        case (uint32_t)MTLAttributeFormatShort4:
        case (uint32_t)MTLAttributeFormatUShort4Normalized:
        case (uint32_t)MTLAttributeFormatShort4Normalized:
        case (uint32_t)MTLAttributeFormatHalf4:
            sz = 8u; al = 2u; break;
        case (uint32_t)MTLAttributeFormatFloat:
        case (uint32_t)MTLAttributeFormatInt:
        case (uint32_t)MTLAttributeFormatUInt:
        case (uint32_t)MTLAttributeFormatInt1010102Normalized:
        case (uint32_t)MTLAttributeFormatUInt1010102Normalized:
        case (uint32_t)MTLAttributeFormatFloatRG11B10:
        case (uint32_t)MTLAttributeFormatFloatRGB9E5:
            sz = 4u; al = 4u; break;
        case (uint32_t)MTLAttributeFormatFloat2:
        case (uint32_t)MTLAttributeFormatInt2:
        case (uint32_t)MTLAttributeFormatUInt2:
            sz = 8u; al = 4u; break;
        case (uint32_t)MTLAttributeFormatFloat3:
        case (uint32_t)MTLAttributeFormatInt3:
        case (uint32_t)MTLAttributeFormatUInt3:
            sz = 12u; al = 4u; break;
        case (uint32_t)MTLAttributeFormatFloat4:
        case (uint32_t)MTLAttributeFormatInt4:
        case (uint32_t)MTLAttributeFormatUInt4:
            sz = 16u; al = 4u; break;
        default:
            return NO;
    }
    *out_size = sz;
    *out_align = al;
    return YES;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static MTL4AccelerationStructureDescriptor *aspf_mtl4_make_as_desc(
    uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    BOOL require_buffers, int32_t *out_rc, char *err, uint32_t err_cap
) {
    *out_rc = ASPF_M4_ERR_INVALID_ARG;
    if ((usage & ~0x37u) != 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLAccelerationStructureUsage bitmask");
        return nil;
    }
    if (inst_opt != NULL && geom_count > 0u) {
        aspf_write_err_cstr(err, err_cap, "acceleration structure descriptor cannot mix geometries and instance descriptor");
        return nil;
    }
    if (inst_opt != NULL) {
        if (inst_opt->instance_desc_type != (uint32_t)MTLAccelerationStructureInstanceDescriptorTypeIndirect &&
            inst_opt->instance_desc_type != (uint32_t)MTLAccelerationStructureInstanceDescriptorTypeIndirectMotion) {
            aspf_write_err_cstr(err, err_cap, "Metal 4 instance descriptor requires Indirect (3) or IndirectMotion (4)");
            return nil;
        }
        if (inst_opt->matrix_layout > 1u) {
            aspf_write_err_cstr(err, err_cap, "invalid instance matrix_layout (> 1)");
            return nil;
        }
        uint64_t min_stride = inst_opt->instance_desc_type == (uint32_t)MTLAccelerationStructureInstanceDescriptorTypeIndirect
            ? (uint64_t)sizeof(MTLIndirectAccelerationStructureInstanceDescriptor)
            : (uint64_t)sizeof(MTLIndirectAccelerationStructureMotionInstanceDescriptor);
        if (inst_opt->instance_stride != 0u &&
            (inst_opt->instance_stride < min_stride || (inst_opt->instance_stride & 3u) != 0u)) {
            aspf_write_err_cstr(err, err_cap, "invalid instance_stride (must be 0 or >= descriptor size and 4-byte aligned)");
            return nil;
        }
        if (inst_opt->instance_buf_addr == 0u) {
            if (inst_opt->instance_buf_len != 0u || (require_buffers && inst_opt->instance_count > 0u)) {
                aspf_write_err_cstr(err, err_cap, "missing instance descriptor buffer GPU address");
                return nil;
            }
        } else {
            if ((inst_opt->instance_buf_addr & 3u) != 0u ||
                !aspf_u64_range_fits(inst_opt->instance_buf_addr, inst_opt->instance_buf_len)) {
                aspf_write_err_cstr(err, err_cap, "unaligned or overflowing instance descriptor buffer range");
                return nil;
            }
            if (!aspf_strided_fits(inst_opt->instance_buf_len, inst_opt->instance_count, inst_opt->instance_stride, min_stride)) {
                aspf_write_err_cstr(err, err_cap, "instance descriptor buffer too small for instance_count");
                *out_rc = ASPF_M4_ERR_OUT_OF_BOUNDS;
                return nil;
            }
        }
        MTL4InstanceAccelerationStructureDescriptor *id_desc = [MTL4InstanceAccelerationStructureDescriptor new];
        if (id_desc == nil) {
            aspf_write_err_cstr(err, err_cap, "MTL4InstanceAccelerationStructureDescriptor allocation failed");
            *out_rc = ASPF_M4_ERR_FAILED;
            return nil;
        }
        id_desc.usage = (MTLAccelerationStructureUsage)(NSUInteger)usage;
        id_desc.instanceDescriptorType = (MTLAccelerationStructureInstanceDescriptorType)(NSUInteger)inst_opt->instance_desc_type;
        id_desc.instanceCount = (NSUInteger)inst_opt->instance_count;
        id_desc.instanceDescriptorStride = (NSUInteger)inst_opt->instance_stride;
        id_desc.instanceTransformationMatrixLayout = (MTLMatrixLayout)(NSInteger)inst_opt->matrix_layout;
        id_desc.instanceDescriptorBuffer = MTL4BufferRangeMake((MTLGPUAddress)inst_opt->instance_buf_addr, inst_opt->instance_buf_len);
        *out_rc = ASPF_M4_ERR_OK;
        return id_desc;
    }

    if (geom_count == 0u || geoms == NULL) {
        aspf_write_err_cstr(err, err_cap, "primitive acceleration structure requires at least one geometry descriptor");
        return nil;
    }
    NSMutableArray<MTL4AccelerationStructureGeometryDescriptor *> *arr = [NSMutableArray arrayWithCapacity:(NSUInteger)geom_count];
    if (arr == nil) {
        aspf_write_err_cstr(err, err_cap, "geometry array allocation failed");
        *out_rc = ASPF_M4_ERR_FAILED;
        return nil;
    }
    for (uint32_t i = 0; i < geom_count; ++i) {
        const aspf_mtl4_as_geom_desc_t *g = &geoms[i];
        if (g->kind > 1u || (g->flags & ~3u) != 0u || g->matrix_layout > 1u ||
            (g->prim_data_stride & 3u) != 0u || (g->prim_data_elem_size & 3u) != 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid acceleration structure geometry descriptor field");
            return nil;
        }
        if (g->prim_data_addr != 0u) {
            if (g->prim_data_elem_size == 0u ||
                (g->prim_data_addr & 3u) != 0u || !aspf_u64_range_fits(g->prim_data_addr, g->prim_data_len) ||
                (g->prim_data_stride != 0u && g->prim_data_stride < g->prim_data_elem_size)) {
                aspf_write_err_cstr(err, err_cap, "invalid primitive data buffer range, element size, or stride");
                return nil;
            }
            if (!aspf_strided_fits(g->prim_data_len, (uint64_t)g->prim_count, (uint64_t)g->prim_data_stride, (uint64_t)g->prim_data_elem_size)) {
                aspf_write_err_cstr(err, err_cap, "primitive data buffer too small for primitive count");
                *out_rc = ASPF_M4_ERR_OUT_OF_BOUNDS;
                return nil;
            }
        } else if (g->prim_data_len != 0u) {
            aspf_write_err_cstr(err, err_cap, "primitive data buffer length non-zero with null address");
            return nil;
        }
        if (g->data_addr == 0u) {
            if (g->data_len != 0u || (require_buffers && g->prim_count > 0u)) {
                aspf_write_err_cstr(err, err_cap, "missing geometry data buffer GPU address");
                return nil;
            }
        } else if (!aspf_u64_range_fits(g->data_addr, g->data_len)) {
            aspf_write_err_cstr(err, err_cap, "overflowing geometry data buffer range");
            return nil;
        }

        MTL4AccelerationStructureGeometryDescriptor *gd = nil;
        if (g->kind == 0u) {
            uint32_t vfmt = g->vertex_format != 0u ? g->vertex_format : (uint32_t)MTLAttributeFormatFloat3;
            uint64_t v_size = 0u;
            uint64_t v_align = 0u;
            if (!aspf_mtl_attr_format_layout(vfmt, &v_size, &v_align)) {
                aspf_write_err_cstr(err, err_cap, "unknown or unsupported triangle vertex_format");
                return nil;
            }
            if (g->index_type > 1u) {
                aspf_write_err_cstr(err, err_cap, "invalid triangle index_type (> 1)");
                return nil;
            }
            if (g->data_stride != 0u && (g->data_stride < v_size || (g->data_stride & (v_align - 1u)) != 0u)) {
                aspf_write_err_cstr(err, err_cap, "triangle vertex_stride must be 0 or >= element size and format-aligned");
                return nil;
            }
            if (g->data_addr != 0u) {
                if ((g->data_addr & (v_align - 1u)) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "triangle vertex buffer address must match vertex_format alignment");
                    return nil;
                }
                if (g->index_addr == 0u) {
                    uint64_t vert_count = 0u;
                    if (__builtin_mul_overflow((uint64_t)g->prim_count, 3u, &vert_count) ||
                        !aspf_strided_fits(g->data_len, vert_count, g->data_stride, v_size)) {
                        aspf_write_err_cstr(err, err_cap, "triangle vertex buffer too small for triangleCount");
                        *out_rc = ASPF_M4_ERR_OUT_OF_BOUNDS;
                        return nil;
                    }
                }
            }
            if (g->index_addr != 0u) {
                uint64_t ia = g->index_type == 0u ? 2u : 4u;
                if ((g->index_addr & (ia - 1u)) != 0u || (g->index_len & (ia - 1u)) != 0u ||
                    !aspf_u64_range_fits(g->index_addr, g->index_len)) {
                    aspf_write_err_cstr(err, err_cap, "unaligned or overflowing triangle index buffer range");
                    return nil;
                }
                if ((uint64_t)g->prim_count > UINT64_MAX / (3u * ia) ||
                    g->index_len < (uint64_t)g->prim_count * 3u * ia) {
                    aspf_write_err_cstr(err, err_cap, "triangle index buffer too small for triangleCount");
                    *out_rc = ASPF_M4_ERR_OUT_OF_BOUNDS;
                    return nil;
                }
            } else if (g->index_len != 0u) {
                aspf_write_err_cstr(err, err_cap, "index buffer length non-zero with null address");
                return nil;
            }
            if (g->transform_addr != 0u) {
                if ((g->transform_addr & 3u) != 0u || !aspf_u64_range_fits(g->transform_addr, g->transform_len) ||
                    g->transform_len < 48u) {
                    aspf_write_err_cstr(err, err_cap, "triangle transform buffer must be 4-byte aligned and >= 48 bytes");
                    return nil;
                }
            } else if (g->transform_len != 0u) {
                aspf_write_err_cstr(err, err_cap, "transform buffer length non-zero with null address");
                return nil;
            }
            MTL4AccelerationStructureTriangleGeometryDescriptor *td = [MTL4AccelerationStructureTriangleGeometryDescriptor new];
            if (td == nil) {
                aspf_write_err_cstr(err, err_cap, "MTL4AccelerationStructureTriangleGeometryDescriptor allocation failed");
                *out_rc = ASPF_M4_ERR_FAILED;
                return nil;
            }
            td.vertexBuffer = MTL4BufferRangeMake((MTLGPUAddress)g->data_addr, g->data_len);
            td.vertexFormat = (MTLAttributeFormat)(NSUInteger)vfmt;
            td.vertexStride = (NSUInteger)g->data_stride;
            td.indexBuffer = MTL4BufferRangeMake((MTLGPUAddress)g->index_addr, g->index_len);
            td.indexType = (MTLIndexType)(NSUInteger)g->index_type;
            td.triangleCount = (NSUInteger)g->prim_count;
            td.transformationMatrixBuffer = MTL4BufferRangeMake((MTLGPUAddress)g->transform_addr, g->transform_len);
            td.transformationMatrixLayout = (MTLMatrixLayout)(NSInteger)g->matrix_layout;
            gd = td;
        } else {
            if (g->index_addr != 0u || g->index_len != 0u || g->transform_addr != 0u || g->transform_len != 0u) {
                aspf_write_err_cstr(err, err_cap, "bounding-box geometry does not accept index or transform buffers");
                return nil;
            }
            if (g->data_stride != 0u && (g->data_stride < 24u || (g->data_stride & 3u) != 0u)) {
                aspf_write_err_cstr(err, err_cap, "bounding-box stride must be 0 or >= 24 and 4-byte aligned");
                return nil;
            }
            if (g->data_addr != 0u) {
                if ((g->data_addr & 3u) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "bounding-box buffer address must be 4-byte aligned");
                    return nil;
                }
                if (!aspf_strided_fits(g->data_len, g->prim_count, g->data_stride, 24u)) {
                    aspf_write_err_cstr(err, err_cap, "bounding-box buffer too small for boundingBoxCount");
                    *out_rc = ASPF_M4_ERR_OUT_OF_BOUNDS;
                    return nil;
                }
            }
            MTL4AccelerationStructureBoundingBoxGeometryDescriptor *bd = [MTL4AccelerationStructureBoundingBoxGeometryDescriptor new];
            if (bd == nil) {
                aspf_write_err_cstr(err, err_cap, "MTL4AccelerationStructureBoundingBoxGeometryDescriptor allocation failed");
                *out_rc = ASPF_M4_ERR_FAILED;
                return nil;
            }
            bd.boundingBoxBuffer = MTL4BufferRangeMake((MTLGPUAddress)g->data_addr, g->data_len);
            bd.boundingBoxStride = (NSUInteger)g->data_stride;
            bd.boundingBoxCount = (NSUInteger)g->prim_count;
            gd = bd;
        }
        gd.intersectionFunctionTableOffset = (NSUInteger)g->ift_offset;
        gd.opaque = (g->flags & (1u << 0)) != 0u;
        gd.allowDuplicateIntersectionFunctionInvocation = (g->flags & (1u << 1)) != 0u;
        if (g->prim_data_addr != 0u) {
            gd.primitiveDataBuffer = MTL4BufferRangeMake((MTLGPUAddress)g->prim_data_addr, g->prim_data_len);
            gd.primitiveDataStride = (NSUInteger)g->prim_data_stride;
            gd.primitiveDataElementSize = (NSUInteger)g->prim_data_elem_size;
        }
        [arr addObject:gd];
    }
    MTL4PrimitiveAccelerationStructureDescriptor *pd = [MTL4PrimitiveAccelerationStructureDescriptor new];
    if (pd == nil) {
        aspf_write_err_cstr(err, err_cap, "MTL4PrimitiveAccelerationStructureDescriptor allocation failed");
        *out_rc = ASPF_M4_ERR_FAILED;
        return nil;
    }
    pd.usage = (MTLAccelerationStructureUsage)(NSUInteger)usage;
    pd.geometryDescriptors = arr;
    *out_rc = ASPF_M4_ERR_OK;
    return pd;
}

int32_t aspf_mtl4_device_as_sizes(
    aspf_mtl_t dev_h, uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    aspf_mtl_as_sizes_t *out_sizes, char *err, uint32_t err_cap
) {
    if (out_sizes != NULL) {
        memset(out_sizes, 0, sizeof(*out_sizes));
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || out_sizes == NULL) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice or output sizes pointer");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (![dev respondsToSelector:@selector(supportsRaytracing)] || ![dev supportsRaytracing] ||
            ![dev respondsToSelector:@selector(accelerationStructureSizesWithDescriptor:)]) {
            aspf_write_err_cstr(err, err_cap, "ray tracing acceleration structures are unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            MTL4AccelerationStructureDescriptor *desc = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                desc = aspf_mtl4_make_as_desc(usage, geoms, geom_count, inst_opt, NO, &rc, err, err_cap);
                if (desc != nil) {
                    MTLAccelerationStructureSizes sz = [dev accelerationStructureSizesWithDescriptor:desc];
                    out_sizes->acceleration_structure_size = (uint64_t)sz.accelerationStructureSize;
                    out_sizes->build_scratch_size = (uint64_t)sz.buildScratchBufferSize;
                    out_sizes->refit_scratch_size = (uint64_t)sz.refitScratchBufferSize;
                    rc = ASPF_M4_ERR_OK;
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "accelerationStructureSizesWithDescriptor");
                memset(out_sizes, 0, sizeof(*out_sizes));
                rc = ASPF_M4_ERR_FAILED;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 acceleration structures require macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_as_new(
    aspf_mtl_t dev_h, uint64_t size, const char *label,
    aspf_mtl_t *out_as, char *err, uint32_t err_cap
) {
    if (out_as != NULL) {
        *out_as = 0u;
    }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (out_as == NULL || dev == nil || size == 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLAccelerationStructure arguments");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (![dev respondsToSelector:@selector(supportsRaytracing)] || ![dev supportsRaytracing] ||
        ![dev respondsToSelector:@selector(newAccelerationStructureWithSize:)]) {
        aspf_write_err_cstr(err, err_cap, "ray tracing acceleration structures are unsupported on this device");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        id<MTLAccelerationStructure> accel = nil;
        NSString *ns_label = nil;
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            accel = [dev newAccelerationStructureWithSize:(NSUInteger)size];
            if (accel == nil) {
                aspf_write_err_cstr(err, err_cap, "newAccelerationStructureWithSize returned nil");
            } else {
                ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) {
                    accel.label = ns_label;
                }
                rc = ASPF_M4_ERR_OK;
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newAccelerationStructureWithSize");
            accel = nil;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (rc == ASPF_M4_ERR_OK && accel != nil) {
            *out_as = aspf_wrap(accel);
        }
        return rc;
    }
}

uint64_t aspf_mtl_as_size(aspf_mtl_t accel_h) {
    id<MTLAccelerationStructure> accel = (id<MTLAccelerationStructure>)aspf_unwrap(accel_h);
    return accel != nil ? (uint64_t)[accel size] : 0u;
}

uint64_t aspf_mtl_as_gpu_resource_id(aspf_mtl_t accel_h) {
    id<MTLAccelerationStructure> accel = (id<MTLAccelerationStructure>)aspf_unwrap(accel_h);
    return (accel != nil && ASPF_RESPONDS(accel, gpuResourceID)) ? [accel gpuResourceID]._impl : 0u;
}

int32_t aspf_mtl4_compute_enc_build_as(
    aspf_mtl_t enc_h, aspf_mtl_t dst_as_h, uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    uint64_t scratch_addr, uint64_t scratch_len,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLAccelerationStructure> dst = (id<MTLAccelerationStructure>)aspf_unwrap(dst_as_h);
        if (enc == nil || dst == nil) {
            aspf_write_err_cstr(err, err_cap, "null compute encoder or destination acceleration structure");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((scratch_addr == 0u && scratch_len != 0u) ||
            (scratch_addr != 0u && ((scratch_addr & 3u) != 0u || !aspf_u64_range_fits(scratch_addr, scratch_len)))) {
            aspf_write_err_cstr(err, err_cap, "invalid scratch buffer GPU address or length");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        id<MTLDevice> dev = dst.device;
        if (dev == nil || ![dev supportsRaytracing] ||
            !ASPF_RESPONDS(enc, buildAccelerationStructure:descriptor:scratchBuffer:)) {
            aspf_write_err_cstr(err, err_cap, "buildAccelerationStructure is unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            MTL4AccelerationStructureDescriptor *desc = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                desc = aspf_mtl4_make_as_desc(usage, geoms, geom_count, inst_opt, YES, &rc, err, err_cap);
                if (desc != nil) {
                    [enc buildAccelerationStructure:dst
                                         descriptor:desc
                                      scratchBuffer:MTL4BufferRangeMake((MTLGPUAddress)scratch_addr, scratch_len)];
                    rc = ASPF_M4_ERR_OK;
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "buildAccelerationStructure");
                rc = ASPF_M4_ERR_FAILED;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 acceleration structures require macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_refit_as(
    aspf_mtl_t enc_h, aspf_mtl_t src_as_h, aspf_mtl_t dst_as_opt, uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    uint64_t scratch_addr, uint64_t scratch_len, uint32_t refit_options,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLAccelerationStructure> src = (id<MTLAccelerationStructure>)aspf_unwrap(src_as_h);
        id<MTLAccelerationStructure> dst = (id<MTLAccelerationStructure>)aspf_unwrap(dst_as_opt);
        if (enc == nil || src == nil || !aspf_handle_opt_valid(dst_as_opt) || (refit_options & ~3u) != 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid refitAccelerationStructure arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((scratch_addr == 0u && scratch_len != 0u) ||
            (scratch_addr != 0u && ((scratch_addr & 3u) != 0u || !aspf_u64_range_fits(scratch_addr, scratch_len)))) {
            aspf_write_err_cstr(err, err_cap, "invalid refit scratch buffer GPU address or length");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        id<MTLDevice> dev = src.device;
        BOOL has_refit = refit_options != 0u
            ? ASPF_RESPONDS(enc, refitAccelerationStructure:descriptor:destination:scratchBuffer:options:)
            : ASPF_RESPONDS(enc, refitAccelerationStructure:descriptor:destination:scratchBuffer:);
        if (dev == nil || ![dev supportsRaytracing] || !has_refit) {
            aspf_write_err_cstr(err, err_cap, "refitAccelerationStructure is unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            MTL4AccelerationStructureDescriptor *desc = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                desc = aspf_mtl4_make_as_desc(usage, geoms, geom_count, inst_opt, YES, &rc, err, err_cap);
                if (desc != nil) {
                    MTL4BufferRange scratch = MTL4BufferRangeMake((MTLGPUAddress)scratch_addr, scratch_len);
                    if (refit_options != 0u) {
                        [enc refitAccelerationStructure:src
                                             descriptor:desc
                                            destination:dst
                                          scratchBuffer:scratch
                                                options:(MTLAccelerationStructureRefitOptions)(NSUInteger)refit_options];
                    } else {
                        [enc refitAccelerationStructure:src
                                             descriptor:desc
                                            destination:dst
                                          scratchBuffer:scratch];
                    }
                    rc = ASPF_M4_ERR_OK;
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "refitAccelerationStructure");
                rc = ASPF_M4_ERR_FAILED;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 acceleration structures require macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_copy_as(aspf_mtl_t enc_h, aspf_mtl_t src_as_h, aspf_mtl_t dst_as_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLAccelerationStructure> src = (id<MTLAccelerationStructure>)aspf_unwrap(src_as_h);
        id<MTLAccelerationStructure> dst = (id<MTLAccelerationStructure>)aspf_unwrap(dst_as_h);
        if (enc == nil || src == nil || dst == nil || src == dst) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ([dst size] < [src size]) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (!ASPF_RESPONDS(enc, copyAccelerationStructure:toAccelerationStructure:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc copyAccelerationStructure:src toAccelerationStructure:dst];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_copy_compact_as(aspf_mtl_t enc_h, aspf_mtl_t src_as_h, aspf_mtl_t dst_as_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLAccelerationStructure> src = (id<MTLAccelerationStructure>)aspf_unwrap(src_as_h);
        id<MTLAccelerationStructure> dst = (id<MTLAccelerationStructure>)aspf_unwrap(dst_as_h);
        if (enc == nil || src == nil || dst == nil || src == dst || [dst size] == 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, copyAndCompactAccelerationStructure:toAccelerationStructure:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc copyAndCompactAccelerationStructure:src toAccelerationStructure:dst];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_write_compacted_as_size(
    aspf_mtl_t enc_h, aspf_mtl_t src_as_h, uint64_t dst_gpu_addr, uint64_t dst_len
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLAccelerationStructure> src = (id<MTLAccelerationStructure>)aspf_unwrap(src_as_h);
        if (enc == nil || src == nil || dst_gpu_addr == 0u || (dst_gpu_addr & 7u) != 0u ||
            !aspf_u64_range_fits(dst_gpu_addr, dst_len)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (dst_len < 8u) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (!ASPF_RESPONDS(enc, writeCompactedAccelerationStructureSize:toBuffer:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc writeCompactedAccelerationStructureSize:src
                                                toBuffer:MTL4BufferRangeMake((MTLGPUAddress)dst_gpu_addr, dst_len)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_vft_new(
    aspf_mtl_t compute_pso_h, uint32_t function_count, const char *label,
    aspf_mtl_t *out_vft, char *err, uint32_t err_cap
) {
    if (out_vft != NULL) {
        *out_vft = 0u;
    }
    id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(compute_pso_h);
    if (out_vft == NULL || pso == nil || function_count == 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLVisibleFunctionTable arguments");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLDevice> dev = pso.device;
    if (dev == nil || ![dev supportsFunctionPointers] ||
        ![pso respondsToSelector:@selector(newVisibleFunctionTableWithDescriptor:)]) {
        aspf_write_err_cstr(err, err_cap, "visible function tables are unsupported on this device");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        MTLVisibleFunctionTableDescriptor *desc = nil;
        NSString *ns_label = nil;
        id<MTLVisibleFunctionTable> vft = nil;
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            desc = [MTLVisibleFunctionTableDescriptor visibleFunctionTableDescriptor];
            if (desc == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLVisibleFunctionTableDescriptor allocation failed");
            } else {
                desc.functionCount = (NSUInteger)function_count;
                vft = [pso newVisibleFunctionTableWithDescriptor:desc];
                if (vft == nil) {
                    aspf_write_err_cstr(err, err_cap, "newVisibleFunctionTableWithDescriptor returned nil");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        vft.label = ns_label;
                    }
                    rc = ASPF_M4_ERR_OK;
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newVisibleFunctionTableWithDescriptor");
            vft = nil;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (rc == ASPF_M4_ERR_OK && vft != nil) {
            *out_vft = aspf_wrap(vft);
        }
        return rc;
    }
}

int32_t aspf_mtl_vft_new_render(
    aspf_mtl_t render_pso_h, uint32_t stage, uint32_t function_count, const char *label,
    aspf_mtl_t *out_vft, char *err, uint32_t err_cap
) {
    if (out_vft != NULL) {
        *out_vft = 0u;
    }
    id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(render_pso_h);
    if (out_vft == NULL || pso == nil || function_count == 0u || stage == 0u || (stage & ~0x1Fu) != 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid render MTLVisibleFunctionTable arguments");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLDevice> dev = pso.device;
    if (dev == nil || ![dev supportsFunctionPointersFromRender] ||
        ![pso respondsToSelector:@selector(newVisibleFunctionTableWithDescriptor:stage:)]) {
        aspf_write_err_cstr(err, err_cap, "render visible function tables are unsupported on this device");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        MTLVisibleFunctionTableDescriptor *desc = nil;
        NSString *ns_label = nil;
        id<MTLVisibleFunctionTable> vft = nil;
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            desc = [MTLVisibleFunctionTableDescriptor visibleFunctionTableDescriptor];
            if (desc == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLVisibleFunctionTableDescriptor allocation failed");
            } else {
                desc.functionCount = (NSUInteger)function_count;
                vft = [pso newVisibleFunctionTableWithDescriptor:desc stage:(MTLRenderStages)(NSUInteger)stage];
                if (vft == nil) {
                    aspf_write_err_cstr(err, err_cap, "newVisibleFunctionTableWithDescriptor:stage: returned nil");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        vft.label = ns_label;
                    }
                    rc = ASPF_M4_ERR_OK;
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newVisibleFunctionTableWithDescriptor:stage:");
            vft = nil;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (rc == ASPF_M4_ERR_OK && vft != nil) {
            *out_vft = aspf_wrap(vft);
        }
        return rc;
    }
}

uint64_t aspf_mtl_vft_gpu_resource_id(aspf_mtl_t vft_h) {
    id<MTLVisibleFunctionTable> vft = (id<MTLVisibleFunctionTable>)aspf_unwrap(vft_h);
    return (vft != nil && ASPF_RESPONDS(vft, gpuResourceID)) ? [vft gpuResourceID]._impl : 0u;
}

int32_t aspf_mtl_ift_new(
    aspf_mtl_t compute_pso_h, uint32_t function_count, const char *label,
    aspf_mtl_t *out_ift, char *err, uint32_t err_cap
) {
    if (out_ift != NULL) {
        *out_ift = 0u;
    }
    id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(compute_pso_h);
    if (out_ift == NULL || pso == nil || function_count == 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLIntersectionFunctionTable arguments");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLDevice> dev = pso.device;
    if (dev == nil || ![dev supportsRaytracing] ||
        ![pso respondsToSelector:@selector(newIntersectionFunctionTableWithDescriptor:)]) {
        aspf_write_err_cstr(err, err_cap, "intersection function tables are unsupported on this device");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        MTLIntersectionFunctionTableDescriptor *desc = nil;
        NSString *ns_label = nil;
        id<MTLIntersectionFunctionTable> ift = nil;
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            desc = [MTLIntersectionFunctionTableDescriptor intersectionFunctionTableDescriptor];
            if (desc == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLIntersectionFunctionTableDescriptor allocation failed");
            } else {
                desc.functionCount = (NSUInteger)function_count;
                ift = [pso newIntersectionFunctionTableWithDescriptor:desc];
                if (ift == nil) {
                    aspf_write_err_cstr(err, err_cap, "newIntersectionFunctionTableWithDescriptor returned nil");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        ift.label = ns_label;
                    }
                    rc = ASPF_M4_ERR_OK;
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newIntersectionFunctionTableWithDescriptor");
            ift = nil;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (rc == ASPF_M4_ERR_OK && ift != nil) {
            *out_ift = aspf_wrap(ift);
        }
        return rc;
    }
}

int32_t aspf_mtl_ift_new_render(
    aspf_mtl_t render_pso_h, uint32_t stage, uint32_t function_count, const char *label,
    aspf_mtl_t *out_ift, char *err, uint32_t err_cap
) {
    if (out_ift != NULL) {
        *out_ift = 0u;
    }
    id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(render_pso_h);
    if (out_ift == NULL || pso == nil || function_count == 0u || stage == 0u || (stage & ~0x1Fu) != 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid render MTLIntersectionFunctionTable arguments");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLDevice> dev = pso.device;
    if (dev == nil || ![dev supportsRaytracingFromRender] ||
        ![pso respondsToSelector:@selector(newIntersectionFunctionTableWithDescriptor:stage:)]) {
        aspf_write_err_cstr(err, err_cap, "render intersection function tables are unsupported on this device");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        MTLIntersectionFunctionTableDescriptor *desc = nil;
        NSString *ns_label = nil;
        id<MTLIntersectionFunctionTable> ift = nil;
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            desc = [MTLIntersectionFunctionTableDescriptor intersectionFunctionTableDescriptor];
            if (desc == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLIntersectionFunctionTableDescriptor allocation failed");
            } else {
                desc.functionCount = (NSUInteger)function_count;
                ift = [pso newIntersectionFunctionTableWithDescriptor:desc stage:(MTLRenderStages)(NSUInteger)stage];
                if (ift == nil) {
                    aspf_write_err_cstr(err, err_cap, "newIntersectionFunctionTableWithDescriptor:stage: returned nil");
                } else {
                    ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) {
                        ift.label = ns_label;
                    }
                    rc = ASPF_M4_ERR_OK;
                }
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newIntersectionFunctionTableWithDescriptor:stage:");
            ift = nil;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (rc == ASPF_M4_ERR_OK && ift != nil) {
            *out_ift = aspf_wrap(ift);
        }
        return rc;
    }
}

uint64_t aspf_mtl_ift_gpu_resource_id(aspf_mtl_t ift_h) {
    id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(ift_h);
    return (ift != nil && ASPF_RESPONDS(ift, gpuResourceID)) ? [ift gpuResourceID]._impl : 0u;
}

int32_t aspf_mtl_ift_set_opaque_triangle(aspf_mtl_t ift_h, uint32_t signature, uint32_t index) {
    id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(ift_h);
    if (ift == nil || (signature & ~0x3FFu) != 0u) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (!ASPF_RESPONDS(ift, setOpaqueTriangleIntersectionFunctionWithSignature:atIndex:)) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    int32_t rc = ASPF_M4_ERR_FAILED;
    @try {
        [ift setOpaqueTriangleIntersectionFunctionWithSignature:(MTLIntersectionFunctionSignature)(NSUInteger)signature
                                                        atIndex:(NSUInteger)index];
        rc = ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        rc = ASPF_M4_ERR_FAILED;
    }
    return rc;
}

int32_t aspf_mtl4_compute_enc_dispatch_rays(
    aspf_mtl_t enc_h, aspf_mtl_t compute_pso_h, aspf_mtl_t arg_table_h,
    const aspf_mtl4_dispatch_rays_desc_t *desc, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(compute_pso_h);
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(arg_table_h);
        if (enc == nil || pso == nil || tbl == nil || desc == NULL ||
            !aspf_handle_opt_valid(desc->accel) || !aspf_handle_opt_valid(desc->vft) ||
            !aspf_handle_opt_valid(desc->ift) ||
            desc->tg_x == 0u || desc->tg_y == 0u || desc->tg_z == 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid dispatch_rays arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((desc->accel != 0u && desc->accel_index == UINT32_MAX) ||
            (desc->vft != 0u && desc->vft_index == UINT32_MAX) ||
            (desc->ift != 0u && desc->ift_index == UINT32_MAX)) {
            aspf_write_err_cstr(err, err_cap, "dispatch_rays resource requires valid buffer binding index");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        id<MTLDevice> dev = pso.device;
        if (dev == nil || ![dev supportsRaytracing] ||
            !ASPF_RESPONDS(tbl, setResource:atBufferIndex:) ||
            !ASPF_RESPONDS(enc, dispatchThreads:threadsPerThreadgroup:)) {
            aspf_write_err_cstr(err, err_cap, "ray-tracing compute dispatch is unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        uint64_t max_tg = (uint64_t)[pso maxTotalThreadsPerThreadgroup];
        uint64_t xy = (uint64_t)desc->tg_x * (uint64_t)desc->tg_y;
        if ((desc->tg_z > 0u && xy > UINT64_MAX / (uint64_t)desc->tg_z) ||
            xy * (uint64_t)desc->tg_z > max_tg) {
            aspf_write_err_cstr(err, err_cap, "dispatch_rays threadgroup size exceeds pipeline maxTotalThreadsPerThreadgroup");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (desc->width == 0u || desc->height == 0u || desc->depth == 0u) {
            return ASPF_M4_ERR_OK;
        }
        id<MTLAccelerationStructure> accel = (id<MTLAccelerationStructure>)aspf_unwrap(desc->accel);
        id<MTLVisibleFunctionTable> vft = (id<MTLVisibleFunctionTable>)aspf_unwrap(desc->vft);
        id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(desc->ift);
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            if (accel != nil) {
                [tbl setResource:[accel gpuResourceID] atBufferIndex:(NSUInteger)desc->accel_index];
            }
            if (vft != nil) {
                [tbl setResource:[vft gpuResourceID] atBufferIndex:(NSUInteger)desc->vft_index];
            }
            if (ift != nil) {
                [tbl setResource:[ift gpuResourceID] atBufferIndex:(NSUInteger)desc->ift_index];
            }
            [enc setComputePipelineState:pso];
            [enc setArgumentTable:tbl];
            [enc dispatchThreads:MTLSizeMake((NSUInteger)desc->width, (NSUInteger)desc->height, (NSUInteger)desc->depth)
           threadsPerThreadgroup:MTLSizeMake((NSUInteger)desc->tg_x, (NSUInteger)desc->tg_y, (NSUInteger)desc->tg_z)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            @autoreleasepool {
                aspf_write_err_ex(err, err_cap, ex, "dispatch_rays");
            }
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 dispatch_rays requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

// ---------------------------------------------------------------------------
// v3: Mesh / Amplification pipelines & draws
// ---------------------------------------------------------------------------
int32_t aspf_mtl4_mesh_pso_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t obj_lib_opt, const char *obj_name_opt,
    aspf_mtl_t mesh_lib_h, const char *mesh_name,
    aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_mesh_pso_opts_t *opts,
    const char *label, aspf_mtl_t *out_pso, char *err, uint32_t err_cap
) {
    if (out_pso != NULL) {
        *out_pso = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> mesh_lib = (id<MTLLibrary>)aspf_unwrap(mesh_lib_h);
        if (out_pso == NULL ||
            !aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(archive_opt) ||
            !aspf_handle_opt_valid(serializer_opt) || !aspf_handle_opt_valid(obj_lib_opt) ||
            !aspf_handle_opt_valid(fs_lib_opt) ||
            (compiler == nil && archive == nil) ||
            mesh_lib == nil || !aspf_cstr_nonempty(mesh_name) || opts == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid mesh PSO arguments (need compiler/archive and mesh function)");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        BOOL has_obj_lib = (obj_lib_opt != 0u);
        BOOL has_obj_name = aspf_cstr_nonempty(obj_name_opt);
        if (has_obj_lib != has_obj_name) {
            aspf_write_err_cstr(err, err_cap, "mismatched object library and object function name");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        BOOL has_fs_lib = (fs_lib_opt != 0u);
        BOOL has_fs_name = aspf_cstr_nonempty(fs_name_opt);
        if (has_fs_lib != has_fs_name) {
            aspf_write_err_cstr(err, err_cap, "mismatched fragment library and fragment function name");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((color_count > 0u && colors == NULL) || color_count > 8u) {
            aspf_write_err_cstr(err, err_cap, "invalid mesh PSO color attachments pointer or count > 8");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        for (uint32_t i = 0; i < color_count; ++i) {
            if (colors[i].blend_enable > 2u) {
                aspf_write_err_cstr(err, err_cap, "invalid mesh PSO color attachment blend_enable (> 2)");
                return ASPF_M4_ERR_INVALID_ARG;
            }
        }
        if (opts->alpha_to_coverage > 1u || opts->alpha_to_one > 1u ||
            opts->rasterization_enabled > 1u || opts->color_mapping_state > 1u ||
            opts->support_icb > 1u || (opts->flags & ~0x1Fu) != 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid mesh PSO option enum or flag value");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        BOOL has_req_obj = (opts->req_object_tg_x != 0u || opts->req_object_tg_y != 0u || opts->req_object_tg_z != 0u);
        if (has_req_obj && (opts->req_object_tg_x == 0u || opts->req_object_tg_y == 0u || opts->req_object_tg_z == 0u)) {
            aspf_write_err_cstr(err, err_cap, "requiredThreadsPerObjectThreadgroup must be all zero or all non-zero");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        BOOL has_req_mesh = (opts->req_mesh_tg_x != 0u || opts->req_mesh_tg_y != 0u || opts->req_mesh_tg_z != 0u);
        if (has_req_mesh && (opts->req_mesh_tg_x == 0u || opts->req_mesh_tg_y == 0u || opts->req_mesh_tg_z == 0u)) {
            aspf_write_err_cstr(err, err_cap, "requiredThreadsPerMeshThreadgroup must be all zero or all non-zero");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!has_fs_lib && opts->rasterization_enabled != 0u) {
            for (uint32_t i = 0; i < color_count; ++i) {
                if (colors[i].pixel_format != 0u) {
                    aspf_write_err_cstr(err, err_cap, "mesh PSO requires a fragment function when rasterization is enabled with an active color attachment");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
        }
        if (NSClassFromString(@"MTL4MeshRenderPipelineDescriptor") == Nil) {
            aspf_write_err_cstr(err, err_cap, "MTL4MeshRenderPipelineDescriptor unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return ASPF_M4_ERR_INVALID_ARG;
            }
            NSString *mesh_ns = aspf_nsstr_opt(mesh_name);
            if (mesh_ns == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 mesh function name");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            NSString *obj_ns = nil;
            if (has_obj_name) {
                obj_ns = aspf_nsstr_opt(obj_name_opt);
                if (obj_ns == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 object function name");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
            NSString *fs_ns = nil;
            if (has_fs_name) {
                fs_ns = aspf_nsstr_opt(fs_name_opt);
                if (fs_ns == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 fragment function name");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
            MTL4MeshRenderPipelineDescriptor *desc = nil;
            MTL4LibraryFunctionDescriptor *obj_fn = nil;
            MTL4LibraryFunctionDescriptor *mesh_fn = nil;
            MTL4LibraryFunctionDescriptor *fs_fn = nil;
            MTL4RenderPipelineColorAttachmentDescriptor *ca = nil;
            MTL4CompilerTaskOptions *task_opts = nil;
            NSError *ns_err = nil;
            id<MTLRenderPipelineState> pso = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            BOOL ready = YES;
            @try {
                desc = [MTL4MeshRenderPipelineDescriptor new];
                mesh_fn = [MTL4LibraryFunctionDescriptor new];
                if (desc == nil || mesh_fn == nil) {
                    aspf_write_err_cstr(err, err_cap, "mesh PSO descriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    mesh_fn.library = mesh_lib;
                    mesh_fn.name = mesh_ns;
                    desc.meshFunctionDescriptor = mesh_fn;
                    if (has_obj_lib) {
                        obj_fn = [MTL4LibraryFunctionDescriptor new];
                        if (obj_fn == nil) {
                            aspf_write_err_cstr(err, err_cap, "object function descriptor allocation failed");
                            ready = NO;
                        } else {
                            obj_fn.library = (id<MTLLibrary>)aspf_unwrap(obj_lib_opt);
                            obj_fn.name = obj_ns;
                            desc.objectFunctionDescriptor = obj_fn;
                        }
                    }
                }
                if (ready && has_fs_lib) {
                    fs_fn = [MTL4LibraryFunctionDescriptor new];
                    if (fs_fn == nil) {
                        aspf_write_err_cstr(err, err_cap, "fragment function descriptor allocation failed");
                        ready = NO;
                    } else {
                        fs_fn.library = (id<MTLLibrary>)aspf_unwrap(fs_lib_opt);
                        fs_fn.name = fs_ns;
                        desc.fragmentFunctionDescriptor = fs_fn;
                    }
                }
                if (ready) {
                    if (opts->max_total_threads_per_object_tg > 0u) {
                        desc.maxTotalThreadsPerObjectThreadgroup = (NSUInteger)opts->max_total_threads_per_object_tg;
                    }
                    if (opts->max_total_threads_per_mesh_tg > 0u) {
                        desc.maxTotalThreadsPerMeshThreadgroup = (NSUInteger)opts->max_total_threads_per_mesh_tg;
                    }
                    if (has_req_obj) {
                        desc.requiredThreadsPerObjectThreadgroup = MTLSizeMake(
                            (NSUInteger)opts->req_object_tg_x, (NSUInteger)opts->req_object_tg_y, (NSUInteger)opts->req_object_tg_z);
                    }
                    if (has_req_mesh) {
                        desc.requiredThreadsPerMeshThreadgroup = MTLSizeMake(
                            (NSUInteger)opts->req_mesh_tg_x, (NSUInteger)opts->req_mesh_tg_y, (NSUInteger)opts->req_mesh_tg_z);
                    }
                    if (opts->payload_memory_length > 0u) {
                        desc.payloadMemoryLength = (NSUInteger)opts->payload_memory_length;
                    }
                    if (opts->max_total_tgs_per_mesh_grid > 0u) {
                        desc.maxTotalThreadgroupsPerMeshGrid = (NSUInteger)opts->max_total_tgs_per_mesh_grid;
                    }
                    desc.objectThreadgroupSizeIsMultipleOfThreadExecutionWidth = (opts->flags & (1u << 0)) != 0u;
                    desc.meshThreadgroupSizeIsMultipleOfThreadExecutionWidth = (opts->flags & (1u << 1)) != 0u;
                    desc.supportObjectBinaryLinking = (opts->flags & (1u << 2)) != 0u;
                    desc.supportMeshBinaryLinking = (opts->flags & (1u << 3)) != 0u;
                    desc.supportFragmentBinaryLinking = (opts->flags & (1u << 4)) != 0u;
                    desc.rasterSampleCount = (NSUInteger)(opts->raster_sample_count > 0u ? opts->raster_sample_count : 1u);
                    desc.alphaToCoverageState = (MTL4AlphaToCoverageState)(NSInteger)opts->alpha_to_coverage;
                    desc.alphaToOneState = (MTL4AlphaToOneState)(NSInteger)opts->alpha_to_one;
                    desc.rasterizationEnabled = opts->rasterization_enabled != 0u;
                    desc.maxVertexAmplificationCount = (NSUInteger)(opts->max_vertex_amp > 0u ? opts->max_vertex_amp : 1u);
                    desc.colorAttachmentMappingState = (MTL4LogicalToPhysicalColorAttachmentMappingState)(NSInteger)opts->color_mapping_state;
                    desc.supportIndirectCommandBuffers = (MTL4IndirectCommandBufferSupportState)(NSInteger)opts->support_icb;
                    // depth_pixel_format / stencil_pixel_format are dynamic on MTL4RenderPassDescriptor in Metal 4.
                    for (uint32_t i = 0; i < color_count; ++i) {
                        ca = desc.colorAttachments[i];
                        ca.pixelFormat = (MTLPixelFormat)(NSUInteger)colors[i].pixel_format;
                        ca.writeMask = (MTLColorWriteMask)(NSUInteger)colors[i].write_mask;
                        uint8_t be = colors[i].blend_enable;
                        if (be == 2u) {
                            ca.blendingState = MTL4BlendStateUnspecialized;
                        } else if (be != 0u) {
                            ca.blendingState = MTL4BlendStateEnabled;
                            ca.rgbBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].rgb_op;
                            ca.alphaBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].alpha_op;
                            ca.sourceRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_rgb;
                            ca.destinationRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_rgb;
                            ca.sourceAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_alpha;
                            ca.destinationAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_alpha;
                        } else {
                            ca.blendingState = MTL4BlendStateDisabled;
                        }
                    }
                    aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : mesh_lib.device, label);

                    if (compiler != nil) {
                        if (archive != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            if (task_opts == nil) {
                                aspf_write_err_cstr(err, err_cap, "MTL4CompilerTaskOptions allocation failed");
                                ready = NO;
                            } else {
                                task_opts.lookupArchives = @[archive];
                            }
                        }
                        if (ready) {
                            pso = [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                        }
                    } else {
                        pso = [archive newRenderPipelineStateWithDescriptor:desc error:&ns_err];
                    }
                    if (ready) {
                        if (pso == nil) {
                            aspf_write_err_ns(err, err_cap, ns_err, "newRenderPipelineStateWithDescriptor (mesh) failed");
                        } else {
                            rc = ASPF_M4_ERR_OK;
                        }
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newRenderPipelineStateWithDescriptor (mesh)");
                pso = nil;
                rc = ASPF_M4_ERR_FAILED;
            }
            if (rc == ASPF_M4_ERR_OK && pso != nil) {
                *out_pso = aspf_wrap(pso);
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 mesh pipelines require macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

static inline BOOL aspf_mesh_tg_dims_valid(uint32_t ox, uint32_t oy, uint32_t oz, uint32_t mx, uint32_t my, uint32_t mz) {
    if (mx == 0u || my == 0u || mz == 0u) {
        return NO;
    }
    BOOL obj_any = (ox != 0u || oy != 0u || oz != 0u);
    BOOL obj_all = (ox != 0u && oy != 0u && oz != 0u);
    return !obj_any || obj_all;
}

int32_t aspf_mtl4_render_enc_draw_mesh_tgs(
    aspf_mtl_t enc_h,
    uint32_t gx, uint32_t gy, uint32_t gz,
    uint32_t ox, uint32_t oy, uint32_t oz,
    uint32_t mx, uint32_t my, uint32_t mz
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || !aspf_mesh_tg_dims_valid(ox, oy, oz, mx, my, mz)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (gx == 0u || gy == 0u || gz == 0u) {
            return ASPF_M4_ERR_OK;
        }
        if (!ASPF_RESPONDS(enc, drawMeshThreadgroups:threadsPerObjectThreadgroup:threadsPerMeshThreadgroup:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc drawMeshThreadgroups:MTLSizeMake((NSUInteger)gx, (NSUInteger)gy, (NSUInteger)gz)
          threadsPerObjectThreadgroup:MTLSizeMake((NSUInteger)ox, (NSUInteger)oy, (NSUInteger)oz)
            threadsPerMeshThreadgroup:MTLSizeMake((NSUInteger)mx, (NSUInteger)my, (NSUInteger)mz)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_render_enc_draw_mesh_tgs_indirect(
    aspf_mtl_t enc_h, uint64_t indirect_gpu_addr,
    uint32_t ox, uint32_t oy, uint32_t oz,
    uint32_t mx, uint32_t my, uint32_t mz
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || indirect_gpu_addr == 0u || (indirect_gpu_addr & 3u) != 0u ||
            !aspf_mesh_tg_dims_valid(ox, oy, oz, mx, my, mz)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, drawMeshThreadgroupsWithIndirectBuffer:threadsPerObjectThreadgroup:threadsPerMeshThreadgroup:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        int32_t rc = ASPF_M4_ERR_FAILED;
        @try {
            [enc drawMeshThreadgroupsWithIndirectBuffer:(MTLGPUAddress)indirect_gpu_addr
                            threadsPerObjectThreadgroup:MTLSizeMake((NSUInteger)ox, (NSUInteger)oy, (NSUInteger)oz)
                              threadsPerMeshThreadgroup:MTLSizeMake((NSUInteger)mx, (NSUInteger)my, (NSUInteger)mz)];
            rc = ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

// ---------------------------------------------------------------------------
// v3: MetalFX Temporal / Denoised / Frame Interpolator
// ---------------------------------------------------------------------------
#if __has_include(<MetalFX/MetalFX.h>)

int32_t aspf_mtl4fx_supports_temporal(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        Class cls = NSClassFromString(@"MTLFXTemporalScalerDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportsMetal4FX:)]) {
            return [MTLFXTemporalScalerDescriptor supportsMetal4FX:dev] ? 1 : 0;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

int32_t aspf_mtl4fx_temporal_new(
    aspf_mtl_t dev_h, aspf_mtl_t compiler_h, const aspf_mtl4fx_temporal_desc_t *desc,
    aspf_mtl_t *out_scaler, char *err, uint32_t err_cap
) {
    if (out_scaler != NULL) {
        *out_scaler = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_h);
        if (out_scaler == NULL || dev == nil || compiler == nil || desc == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXTemporalScaler arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (desc->input_width == 0u || desc->input_height == 0u ||
            desc->output_width < desc->input_width || desc->output_height < desc->input_height ||
            desc->color_format == 0u || desc->depth_format == 0u ||
            desc->motion_format == 0u || desc->output_format == 0u ||
            (desc->flags & ~0x3Fu) != 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid MTLFXTemporalScalerDescriptor dimensions, formats, or flags");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((desc->flags & (1u << 5)) != 0u && desc->reactive_mask_format == 0u) {
            aspf_write_err_cstr(err, err_cap, "reactive_mask flag set with invalid reactive_mask_format");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((desc->flags & (1u << 2)) != 0u &&
            (!isfinite(desc->input_content_min_scale) || !isfinite(desc->input_content_max_scale) ||
             desc->input_content_min_scale < 1.0f || desc->input_content_max_scale < desc->input_content_min_scale)) {
            aspf_write_err_cstr(err, err_cap, "invalid temporal scaler input content scale range");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_mtl4fx_supports_temporal(dev_h)) {
            aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            MTLFXTemporalScalerDescriptor *d = nil;
            id<MTL4FXTemporalScaler> scaler = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            BOOL ready = YES;
            @try {
                d = [MTLFXTemporalScalerDescriptor new];
                if (d == nil || ![d respondsToSelector:@selector(newTemporalScalerWithDevice:compiler:)]) {
                    aspf_write_err_cstr(err, err_cap, "newTemporalScalerWithDevice:compiler: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
                if (ready) {
                    d.inputWidth = (NSUInteger)desc->input_width;
                    d.inputHeight = (NSUInteger)desc->input_height;
                    d.outputWidth = (NSUInteger)desc->output_width;
                    d.outputHeight = (NSUInteger)desc->output_height;
                    d.colorTextureFormat = (MTLPixelFormat)(NSUInteger)desc->color_format;
                    d.depthTextureFormat = (MTLPixelFormat)(NSUInteger)desc->depth_format;
                    d.motionTextureFormat = (MTLPixelFormat)(NSUInteger)desc->motion_format;
                    d.outputTextureFormat = (MTLPixelFormat)(NSUInteger)desc->output_format;
                    d.autoExposureEnabled = (desc->flags & (1u << 0)) != 0u;
                    d.requiresSynchronousInitialization = (desc->flags & (1u << 1)) != 0u;
                    if ((desc->flags & (1u << 2)) != 0u) {
                        d.inputContentPropertiesEnabled = YES;
                        d.inputContentMinScale = desc->input_content_min_scale;
                        d.inputContentMaxScale = desc->input_content_max_scale;
                    }
                    if (desc->reactive_mask_format != 0u) {
                        d.reactiveMaskTextureEnabled = YES;
                        d.reactiveMaskTextureFormat = (MTLPixelFormat)(NSUInteger)desc->reactive_mask_format;
                    }
                    if ((desc->flags & (1u << 3)) != 0u) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if ([d respondsToSelector:@selector(setOutputResolutionMotionVectorsEnabled:)]) {
                                d.outputResolutionMotionVectorsEnabled = YES;
                            } else {
                                aspf_write_err_cstr(err, err_cap, "setOutputResolutionMotionVectorsEnabled: unavailable");
                                rc = ASPF_M4_ERR_UNSUPPORTED;
                                ready = NO;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            aspf_write_err_cstr(err, err_cap, "outputResolutionMotionVectorsEnabled requires macOS 27.0+");
                            rc = ASPF_M4_ERR_UNSUPPORTED;
                            ready = NO;
                        }
                    }
                }
                if (ready && (desc->flags & (1u << 4)) != 0u) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        if ([d respondsToSelector:@selector(setJitteredMotionVectorsEnabled:)]) {
                            d.jitteredMotionVectorsEnabled = YES;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setJitteredMotionVectorsEnabled: unavailable");
                            rc = ASPF_M4_ERR_UNSUPPORTED;
                            ready = NO;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "jitteredMotionVectorsEnabled requires macOS 27.0+");
                        rc = ASPF_M4_ERR_UNSUPPORTED;
                        ready = NO;
                    }
                }
                if (ready) {
                    scaler = [d newTemporalScalerWithDevice:dev compiler:compiler];
                    if (scaler == nil) {
                        aspf_write_err_cstr(err, err_cap, "newTemporalScalerWithDevice:compiler: returned nil");
                    } else {
                        rc = ASPF_M4_ERR_OK;
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newTemporalScalerWithDevice:compiler:");
                scaler = nil;
                rc = ASPF_M4_ERR_FAILED;
            }
            if (rc == ASPF_M4_ERR_OK && scaler != nil) {
                *out_scaler = aspf_wrap(scaler);
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_temporal_usages(aspf_mtl_t scaler_h, aspf_mtl4fx_temporal_usages_t *out) {
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXTemporalScaler> s = (id<MTL4FXTemporalScaler>)aspf_unwrap(scaler_h);
        if (s == nil || out == NULL) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        out->color = (uint32_t)s.colorTextureUsage;
        out->depth = (uint32_t)s.depthTextureUsage;
        out->motion = (uint32_t)s.motionTextureUsage;
        out->output = (uint32_t)s.outputTextureUsage;
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            if ([s respondsToSelector:@selector(reactiveMaskTextureUsage)]) {
                out->reactive_mask = (uint32_t)s.reactiveMaskTextureUsage;
            }
        ASPF_MTL_AVAIL_POP } else if ([s respondsToSelector:@selector(reactiveTextureUsage)]) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            out->reactive_mask = (uint32_t)s.reactiveTextureUsage;
#pragma clang diagnostic pop
        }
        return ASPF_M4_ERR_OK;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_temporal_encode(
    aspf_mtl_t scaler_h, aspf_mtl_t cb_h, const aspf_mtl4fx_temporal_encode_t *params,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXTemporalScaler> s = (id<MTL4FXTemporalScaler>)aspf_unwrap(scaler_h);
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (s == nil || cb == nil || params == NULL ||
            !aspf_handle_req_valid(params->color_tex) || !aspf_handle_req_valid(params->depth_tex) ||
            !aspf_handle_req_valid(params->motion_tex) || !aspf_handle_req_valid(params->output_tex) ||
            !aspf_handle_opt_valid(params->exposure_tex) || !aspf_handle_opt_valid(params->reactive_mask_tex) ||
            !aspf_handle_opt_valid(params->fence) ||
            (params->flags & ~3u) != 0u ||
            !isfinite(params->pre_exposure) || params->pre_exposure <= 0.0f ||
            !isfinite(params->jitter_offset_x) || !isfinite(params->jitter_offset_y) ||
            !isfinite(params->motion_vector_scale_x) || !isfinite(params->motion_vector_scale_y)) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXTemporalScaler encode arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((params->content_width != 0u && params->content_width > (uint32_t)s.inputWidth) ||
            (params->content_height != 0u && params->content_height > (uint32_t)s.inputHeight)) {
            aspf_write_err_cstr(err, err_cap, "temporal scaler content dimensions exceed input dimensions");
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        @autoreleasepool {
            id<MTLTexture> color = (id<MTLTexture>)aspf_unwrap(params->color_tex);
            id<MTLTexture> depth = (id<MTLTexture>)aspf_unwrap(params->depth_tex);
            id<MTLTexture> motion = (id<MTLTexture>)aspf_unwrap(params->motion_tex);
            id<MTLTexture> output = (id<MTLTexture>)aspf_unwrap(params->output_tex);
            id<MTLTexture> exposure = (id<MTLTexture>)aspf_unwrap(params->exposure_tex);
            id<MTLTexture> reactive = (id<MTLTexture>)aspf_unwrap(params->reactive_mask_tex);
            id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(params->fence);
            BOOL has_drs = s.inputContentMaxScale > s.inputContentMinScale;
            NSUInteger req_w = (has_drs && params->content_width != 0u) ? (NSUInteger)params->content_width : s.inputWidth;
            NSUInteger req_h = (has_drs && params->content_height != 0u) ? (NSUInteger)params->content_height : s.inputHeight;
            if (color.width < req_w || color.height < req_h ||
                depth.width < req_w || depth.height < req_h ||
                motion.width < req_w || motion.height < req_h ||
                output.width < s.outputWidth || output.height < s.outputHeight ||
                (reactive != nil && (reactive.width < req_w || reactive.height < req_h))) {
                aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler texture dimensions smaller than required");
                return ASPF_M4_ERR_OUT_OF_BOUNDS;
            }
            if (color.pixelFormat != s.colorTextureFormat ||
                depth.pixelFormat != s.depthTextureFormat ||
                motion.pixelFormat != s.motionTextureFormat ||
                output.pixelFormat != s.outputTextureFormat) {
                aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler texture pixel format mismatch");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                s.colorTexture = color;
                s.depthTexture = depth;
                s.motionTexture = motion;
                s.outputTexture = output;
                s.exposureTexture = exposure;
                s.reactiveMaskTexture = reactive;
                s.fence = fence;
                if (params->content_width != 0u) {
                    s.inputContentWidth = (NSUInteger)params->content_width;
                }
                if (params->content_height != 0u) {
                    s.inputContentHeight = (NSUInteger)params->content_height;
                }
                s.preExposure = params->pre_exposure;
                s.jitterOffsetX = params->jitter_offset_x;
                s.jitterOffsetY = params->jitter_offset_y;
                s.motionVectorScaleX = params->motion_vector_scale_x;
                s.motionVectorScaleY = params->motion_vector_scale_y;
                s.reset = (params->flags & (1u << 0)) != 0u;
                s.depthReversed = (params->flags & (1u << 1)) != 0u;
                [s encodeToCommandBuffer:cb];
                rc = ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTL4FXTemporalScaler encode");
                rc = ASPF_M4_ERR_FAILED;
            }
            @try {
                s.colorTexture = nil;
                s.depthTexture = nil;
                s.motionTexture = nil;
                s.outputTexture = nil;
                s.exposureTexture = nil;
                s.reactiveMaskTexture = nil;
                s.fence = nil;
            } @catch (NSException *ex) {
                (void)ex;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_supports_temporal_denoised(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        Class cls = NSClassFromString(@"MTLFXTemporalDenoisedScalerDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportsMetal4FX:)]) {
            return [MTLFXTemporalDenoisedScalerDescriptor supportsMetal4FX:dev] ? 1 : 0;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

int32_t aspf_mtl4fx_temporal_denoised_new(
    aspf_mtl_t dev_h, aspf_mtl_t compiler_h, const aspf_mtl4fx_denoised_desc_t *desc,
    aspf_mtl_t *out_scaler, char *err, uint32_t err_cap
) {
    if (out_scaler != NULL) {
        *out_scaler = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_h);
        if (out_scaler == NULL || dev == nil || compiler == nil || desc == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXTemporalDenoisedScaler arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (desc->input_width == 0u || desc->input_height == 0u ||
            desc->output_width < desc->input_width || desc->output_height < desc->input_height ||
            desc->color_format == 0u || desc->depth_format == 0u ||
            desc->motion_format == 0u || desc->output_format == 0u ||
            (desc->flags & ~0x3Fu) != 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid MTLFXTemporalDenoisedScalerDescriptor dimensions, formats, or flags");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (((desc->flags & (1u << 2)) != 0u && desc->reactive_mask_format == 0u) ||
            ((desc->flags & (1u << 3)) != 0u && desc->specular_hit_distance_format == 0u) ||
            ((desc->flags & (1u << 4)) != 0u && desc->denoise_strength_mask_format == 0u) ||
            ((desc->flags & (1u << 5)) != 0u && desc->transparency_overlay_format == 0u)) {
            aspf_write_err_cstr(err, err_cap, "denoised scaler optional texture flag set with zero pixel format");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_mtl4fx_supports_temporal_denoised(dev_h)) {
            aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalDenoisedScaler unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            MTLFXTemporalDenoisedScalerDescriptor *d = nil;
            id<MTL4FXTemporalDenoisedScaler> scaler = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                d = [MTLFXTemporalDenoisedScalerDescriptor new];
                if (d == nil || ![d respondsToSelector:@selector(newTemporalDenoisedScalerWithDevice:compiler:)]) {
                    aspf_write_err_cstr(err, err_cap, "newTemporalDenoisedScalerWithDevice:compiler: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                } else {
                    d.inputWidth = (NSUInteger)desc->input_width;
                    d.inputHeight = (NSUInteger)desc->input_height;
                    d.outputWidth = (NSUInteger)desc->output_width;
                    d.outputHeight = (NSUInteger)desc->output_height;
                    d.colorTextureFormat = (MTLPixelFormat)(NSUInteger)desc->color_format;
                    d.depthTextureFormat = (MTLPixelFormat)(NSUInteger)desc->depth_format;
                    d.motionTextureFormat = (MTLPixelFormat)(NSUInteger)desc->motion_format;
                    d.outputTextureFormat = (MTLPixelFormat)(NSUInteger)desc->output_format;
                    if (desc->diffuse_albedo_format != 0u) {
                        d.diffuseAlbedoTextureFormat = (MTLPixelFormat)(NSUInteger)desc->diffuse_albedo_format;
                    }
                    if (desc->specular_albedo_format != 0u) {
                        d.specularAlbedoTextureFormat = (MTLPixelFormat)(NSUInteger)desc->specular_albedo_format;
                    }
                    if (desc->normal_format != 0u) {
                        d.normalTextureFormat = (MTLPixelFormat)(NSUInteger)desc->normal_format;
                    }
                    if (desc->roughness_format != 0u) {
                        d.roughnessTextureFormat = (MTLPixelFormat)(NSUInteger)desc->roughness_format;
                    }
                    d.autoExposureEnabled = (desc->flags & (1u << 0)) != 0u;
                    d.requiresSynchronousInitialization = (desc->flags & (1u << 1)) != 0u;
                    if (desc->reactive_mask_format != 0u) {
                        d.reactiveMaskTextureEnabled = YES;
                        d.reactiveMaskTextureFormat = (MTLPixelFormat)(NSUInteger)desc->reactive_mask_format;
                    }
                    if (desc->specular_hit_distance_format != 0u) {
                        d.specularHitDistanceTextureEnabled = YES;
                        d.specularHitDistanceTextureFormat = (MTLPixelFormat)(NSUInteger)desc->specular_hit_distance_format;
                    }
                    if (desc->denoise_strength_mask_format != 0u) {
                        d.denoiseStrengthMaskTextureEnabled = YES;
                        d.denoiseStrengthMaskTextureFormat = (MTLPixelFormat)(NSUInteger)desc->denoise_strength_mask_format;
                    }
                    if (desc->transparency_overlay_format != 0u) {
                        d.transparencyOverlayTextureEnabled = YES;
                        d.transparencyOverlayTextureFormat = (MTLPixelFormat)(NSUInteger)desc->transparency_overlay_format;
                    }
                    scaler = [d newTemporalDenoisedScalerWithDevice:dev compiler:compiler];
                    if (scaler == nil) {
                        aspf_write_err_cstr(err, err_cap, "newTemporalDenoisedScalerWithDevice:compiler: returned nil");
                    } else {
                        rc = ASPF_M4_ERR_OK;
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newTemporalDenoisedScalerWithDevice:compiler:");
                scaler = nil;
                rc = ASPF_M4_ERR_FAILED;
            }
            if (rc == ASPF_M4_ERR_OK && scaler != nil) {
                *out_scaler = aspf_wrap(scaler);
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalDenoisedScaler requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_temporal_denoised_usages(aspf_mtl_t scaler_h, aspf_mtl4fx_denoised_usages_t *out) {
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXTemporalDenoisedScaler> s = (id<MTL4FXTemporalDenoisedScaler>)aspf_unwrap(scaler_h);
        if (s == nil || out == NULL) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        out->color = (uint32_t)s.colorTextureUsage;
        out->depth = (uint32_t)s.depthTextureUsage;
        out->motion = (uint32_t)s.motionTextureUsage;
        out->diffuse_albedo = (uint32_t)s.diffuseAlbedoTextureUsage;
        out->specular_albedo = (uint32_t)s.specularAlbedoTextureUsage;
        out->normal = (uint32_t)s.normalTextureUsage;
        out->roughness = (uint32_t)s.roughnessTextureUsage;
        out->specular_hit_distance = (uint32_t)s.specularHitDistanceTextureUsage;
        out->denoise_strength_mask = (uint32_t)s.denoiseStrengthMaskTextureUsage;
        out->transparency_overlay = (uint32_t)s.transparencyOverlayTextureUsage;
        out->output = (uint32_t)s.outputTextureUsage;
        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
            if ([s respondsToSelector:@selector(reactiveMaskTextureUsage)]) {
                out->reactive_mask = (uint32_t)s.reactiveMaskTextureUsage;
            }
        ASPF_MTL_AVAIL_POP } else if ([s respondsToSelector:@selector(reactiveTextureUsage)]) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            out->reactive_mask = (uint32_t)s.reactiveTextureUsage;
#pragma clang diagnostic pop
        }
        return ASPF_M4_ERR_OK;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_temporal_denoised_encode(
    aspf_mtl_t scaler_h, aspf_mtl_t cb_h, const aspf_mtl4fx_denoised_encode_t *params,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXTemporalDenoisedScaler> s = (id<MTL4FXTemporalDenoisedScaler>)aspf_unwrap(scaler_h);
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (s == nil || cb == nil || params == NULL ||
            !aspf_handle_req_valid(params->color_tex) || !aspf_handle_req_valid(params->depth_tex) ||
            !aspf_handle_req_valid(params->motion_tex) || !aspf_handle_req_valid(params->output_tex) ||
            !aspf_handle_opt_valid(params->diffuse_albedo_tex) || !aspf_handle_opt_valid(params->specular_albedo_tex) ||
            !aspf_handle_opt_valid(params->normal_tex) || !aspf_handle_opt_valid(params->roughness_tex) ||
            !aspf_handle_opt_valid(params->specular_hit_distance_tex) || !aspf_handle_opt_valid(params->denoise_strength_mask_tex) ||
            !aspf_handle_opt_valid(params->transparency_overlay_tex) || !aspf_handle_opt_valid(params->exposure_tex) ||
            !aspf_handle_opt_valid(params->reactive_mask_tex) || !aspf_handle_opt_valid(params->fence) ||
            (params->flags & ~3u) != 0u ||
            !isfinite(params->pre_exposure) || params->pre_exposure <= 0.0f ||
            !isfinite(params->jitter_offset_x) || !isfinite(params->jitter_offset_y) ||
            !isfinite(params->motion_vector_scale_x) || !isfinite(params->motion_vector_scale_y) ||
            !aspf_floats_finite(params->world_to_view, 16u) ||
            !aspf_floats_finite(params->view_to_clip, 16u)) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXTemporalDenoisedScaler encode arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        simd_float4x4 w2v;
        simd_float4x4 v2c;
        memcpy(&w2v, params->world_to_view, sizeof(w2v));
        memcpy(&v2c, params->view_to_clip, sizeof(v2c));
        @autoreleasepool {
            id<MTLTexture> color = (id<MTLTexture>)aspf_unwrap(params->color_tex);
            id<MTLTexture> depth = (id<MTLTexture>)aspf_unwrap(params->depth_tex);
            id<MTLTexture> motion = (id<MTLTexture>)aspf_unwrap(params->motion_tex);
            id<MTLTexture> diffuse = (id<MTLTexture>)aspf_unwrap(params->diffuse_albedo_tex);
            id<MTLTexture> specular = (id<MTLTexture>)aspf_unwrap(params->specular_albedo_tex);
            id<MTLTexture> normal = (id<MTLTexture>)aspf_unwrap(params->normal_tex);
            id<MTLTexture> roughness = (id<MTLTexture>)aspf_unwrap(params->roughness_tex);
            id<MTLTexture> hit_dist = (id<MTLTexture>)aspf_unwrap(params->specular_hit_distance_tex);
            id<MTLTexture> strength = (id<MTLTexture>)aspf_unwrap(params->denoise_strength_mask_tex);
            id<MTLTexture> overlay = (id<MTLTexture>)aspf_unwrap(params->transparency_overlay_tex);
            id<MTLTexture> exposure = (id<MTLTexture>)aspf_unwrap(params->exposure_tex);
            id<MTLTexture> reactive = (id<MTLTexture>)aspf_unwrap(params->reactive_mask_tex);
            id<MTLTexture> output = (id<MTLTexture>)aspf_unwrap(params->output_tex);
            id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(params->fence);
            if (color.width < s.inputWidth || color.height < s.inputHeight ||
                depth.width < s.inputWidth || depth.height < s.inputHeight ||
                motion.width < s.inputWidth || motion.height < s.inputHeight ||
                output.width < s.outputWidth || output.height < s.outputHeight ||
                (reactive != nil && (reactive.width < s.inputWidth || reactive.height < s.inputHeight))) {
                aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalDenoisedScaler texture dimensions smaller than required");
                return ASPF_M4_ERR_OUT_OF_BOUNDS;
            }
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                s.colorTexture = color;
                s.depthTexture = depth;
                s.motionTexture = motion;
                s.diffuseAlbedoTexture = diffuse;
                s.specularAlbedoTexture = specular;
                s.normalTexture = normal;
                s.roughnessTexture = roughness;
                s.specularHitDistanceTexture = hit_dist;
                s.denoiseStrengthMaskTexture = strength;
                s.transparencyOverlayTexture = overlay;
                s.exposureTexture = exposure;
                s.reactiveMaskTexture = reactive;
                s.outputTexture = output;
                s.fence = fence;
                s.worldToViewMatrix = w2v;
                s.viewToClipMatrix = v2c;
                s.preExposure = params->pre_exposure;
                s.jitterOffsetX = params->jitter_offset_x;
                s.jitterOffsetY = params->jitter_offset_y;
                s.motionVectorScaleX = params->motion_vector_scale_x;
                s.motionVectorScaleY = params->motion_vector_scale_y;
                s.shouldResetHistory = (params->flags & (1u << 0)) != 0u;
                s.depthReversed = (params->flags & (1u << 1)) != 0u;
                [s encodeToCommandBuffer:cb];
                rc = ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTL4FXTemporalDenoisedScaler encode");
                rc = ASPF_M4_ERR_FAILED;
            }
            @try {
                s.colorTexture = nil;
                s.depthTexture = nil;
                s.motionTexture = nil;
                s.diffuseAlbedoTexture = nil;
                s.specularAlbedoTexture = nil;
                s.normalTexture = nil;
                s.roughnessTexture = nil;
                s.specularHitDistanceTexture = nil;
                s.denoiseStrengthMaskTexture = nil;
                s.transparencyOverlayTexture = nil;
                s.exposureTexture = nil;
                s.reactiveMaskTexture = nil;
                s.outputTexture = nil;
                s.fence = nil;
            } @catch (NSException *ex) {
                (void)ex;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalDenoisedScaler requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_supports_frame_interpolator(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        Class cls = NSClassFromString(@"MTLFXFrameInterpolatorDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportsMetal4FX:)]) {
            return [MTLFXFrameInterpolatorDescriptor supportsMetal4FX:dev] ? 1 : 0;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

int32_t aspf_mtl4fx_frame_interpolator_new(
    aspf_mtl_t dev_h, aspf_mtl_t compiler_h, const aspf_mtl4fx_frame_interp_desc_t *desc,
    aspf_mtl_t *out_interp, char *err, uint32_t err_cap
) {
    if (out_interp != NULL) {
        *out_interp = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_h);
        if (out_interp == NULL || dev == nil || compiler == nil || desc == NULL ||
            !aspf_handle_opt_valid(desc->scaler)) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXFrameInterpolator arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (desc->input_width == 0u || desc->input_height == 0u ||
            desc->output_width < desc->input_width || desc->output_height < desc->input_height ||
            desc->color_format == 0u || desc->depth_format == 0u ||
            desc->motion_format == 0u || desc->output_format == 0u ||
            (desc->flags & ~3u) != 0u) {
            aspf_write_err_cstr(err, err_cap, "invalid MTLFXFrameInterpolatorDescriptor dimensions, formats, or flags");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!aspf_mtl4fx_supports_frame_interpolator(dev_h)) {
            aspf_write_err_cstr(err, err_cap, "MTL4FXFrameInterpolator unsupported on this device");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            id scaler_obj = aspf_unwrap(desc->scaler);
            if (scaler_obj != nil && ![scaler_obj conformsToProtocol:@protocol(MTLFXFrameInterpolatableScaler)]) {
                aspf_write_err_cstr(err, err_cap, "frame interpolator scaler does not conform to MTLFXFrameInterpolatableScaler");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            MTLFXFrameInterpolatorDescriptor *d = nil;
            id<MTL4FXFrameInterpolator> interp = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            BOOL ready = YES;
            @try {
                d = [MTLFXFrameInterpolatorDescriptor new];
                if (d == nil || ![d respondsToSelector:@selector(newFrameInterpolatorWithDevice:compiler:)]) {
                    aspf_write_err_cstr(err, err_cap, "newFrameInterpolatorWithDevice:compiler: unavailable");
                    rc = ASPF_M4_ERR_UNSUPPORTED;
                    ready = NO;
                }
                if (ready) {
                    d.inputWidth = (NSUInteger)desc->input_width;
                    d.inputHeight = (NSUInteger)desc->input_height;
                    d.outputWidth = (NSUInteger)desc->output_width;
                    d.outputHeight = (NSUInteger)desc->output_height;
                    d.colorTextureFormat = (MTLPixelFormat)(NSUInteger)desc->color_format;
                    d.depthTextureFormat = (MTLPixelFormat)(NSUInteger)desc->depth_format;
                    d.motionTextureFormat = (MTLPixelFormat)(NSUInteger)desc->motion_format;
                    d.outputTextureFormat = (MTLPixelFormat)(NSUInteger)desc->output_format;
                    if (desc->ui_texture_format != 0u) {
                        d.uiTextureFormat = (MTLPixelFormat)(NSUInteger)desc->ui_texture_format;
                    }
                    if (scaler_obj != nil) {
                        d.scaler = (id<MTLFXFrameInterpolatableScaler>)scaler_obj;
                    }
                    if ((desc->flags & (1u << 0)) != 0u) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if ([d respondsToSelector:@selector(setDistortionTextureEnabled:)]) {
                                d.distortionTextureEnabled = YES;
                            } else {
                                aspf_write_err_cstr(err, err_cap, "setDistortionTextureEnabled: unavailable");
                                rc = ASPF_M4_ERR_UNSUPPORTED;
                                ready = NO;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            aspf_write_err_cstr(err, err_cap, "distortionTextureEnabled requires macOS 27.0+");
                            rc = ASPF_M4_ERR_UNSUPPORTED;
                            ready = NO;
                        }
                    }
                }
                if (ready && (desc->flags & (1u << 1)) != 0u) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        if ([d respondsToSelector:@selector(setRequiresPrevColorTexture:)]) {
                            d.requiresPrevColorTexture = NO;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setRequiresPrevColorTexture: unavailable");
                            rc = ASPF_M4_ERR_UNSUPPORTED;
                            ready = NO;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "requiresPrevColorTexture requires macOS 27.0+");
                        rc = ASPF_M4_ERR_UNSUPPORTED;
                        ready = NO;
                    }
                }
                if (ready) {
                    interp = [d newFrameInterpolatorWithDevice:dev compiler:compiler];
                    if (interp == nil) {
                        aspf_write_err_cstr(err, err_cap, "newFrameInterpolatorWithDevice:compiler: returned nil");
                    } else {
                        rc = ASPF_M4_ERR_OK;
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newFrameInterpolatorWithDevice:compiler:");
                interp = nil;
                rc = ASPF_M4_ERR_FAILED;
            }
            if (rc == ASPF_M4_ERR_OK && interp != nil) {
                *out_interp = aspf_wrap(interp);
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXFrameInterpolator requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_frame_interpolator_usages(aspf_mtl_t interp_h, aspf_mtl4fx_frame_interp_usages_t *out) {
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXFrameInterpolator> fi = (id<MTL4FXFrameInterpolator>)aspf_unwrap(interp_h);
        if (fi == nil || out == NULL) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        out->color = (uint32_t)fi.colorTextureUsage;
        out->depth = (uint32_t)fi.depthTextureUsage;
        out->motion = (uint32_t)fi.motionTextureUsage;
        out->ui = (uint32_t)fi.uiTextureUsage;
        out->output = (uint32_t)fi.outputTextureUsage;
        return ASPF_M4_ERR_OK;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4fx_frame_interpolator_encode(
    aspf_mtl_t interp_h, aspf_mtl_t cb_h, const aspf_mtl4fx_frame_interp_encode_t *params,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXFrameInterpolator> fi = (id<MTL4FXFrameInterpolator>)aspf_unwrap(interp_h);
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (fi == nil || cb == nil || params == NULL ||
            !aspf_handle_req_valid(params->color_tex) || !aspf_handle_req_valid(params->depth_tex) ||
            !aspf_handle_req_valid(params->motion_tex) || !aspf_handle_req_valid(params->output_tex) ||
            !aspf_handle_opt_valid(params->prev_color_tex) || !aspf_handle_opt_valid(params->ui_tex) ||
            !aspf_handle_opt_valid(params->distortion_tex) || !aspf_handle_opt_valid(params->fence) ||
            (params->flags & ~0xFu) != 0u ||
            !isfinite(params->delta_time) || params->delta_time <= 0.0f ||
            !isfinite(params->near_plane) || params->near_plane <= 0.0f ||
            !isfinite(params->far_plane) || params->far_plane <= 0.0f ||
            params->near_plane == params->far_plane ||
            !isfinite(params->field_of_view_deg) || params->field_of_view_deg <= 0.0f || params->field_of_view_deg >= 180.0f ||
            !isfinite(params->aspect_ratio) || params->aspect_ratio <= 0.0f ||
            !isfinite(params->jitter_offset_x) || !isfinite(params->jitter_offset_y) ||
            !isfinite(params->motion_vector_scale_x) || !isfinite(params->motion_vector_scale_y)) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXFrameInterpolator encode arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        BOOL has_mats = (params->flags & (1u << 3)) != 0u;
        if (has_mats && (!aspf_floats_finite(params->world_to_view, 16u) || !aspf_floats_finite(params->view_to_clip, 16u))) {
            aspf_write_err_cstr(err, err_cap, "frame interpolator camera matrices must be finite");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        @autoreleasepool {
            id<MTLTexture> color = (id<MTLTexture>)aspf_unwrap(params->color_tex);
            id<MTLTexture> prev_color = (id<MTLTexture>)aspf_unwrap(params->prev_color_tex);
            id<MTLTexture> depth = (id<MTLTexture>)aspf_unwrap(params->depth_tex);
            id<MTLTexture> motion = (id<MTLTexture>)aspf_unwrap(params->motion_tex);
            id<MTLTexture> ui = (id<MTLTexture>)aspf_unwrap(params->ui_tex);
            id<MTLTexture> distortion = (id<MTLTexture>)aspf_unwrap(params->distortion_tex);
            id<MTLTexture> output = (id<MTLTexture>)aspf_unwrap(params->output_tex);
            id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(params->fence);
            BOOL set_distortion = NO;
            int32_t rc = ASPF_M4_ERR_FAILED;
            BOOL ready = YES;
            @try {
                if (distortion != nil) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        if (ASPF_RESPONDS(fi, setDistortionTexture:)) {
                            fi.distortionTexture = distortion;
                            set_distortion = YES;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setDistortionTexture: unavailable");
                            rc = ASPF_M4_ERR_UNSUPPORTED;
                            ready = NO;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "distortionTexture requires macOS 27.0+");
                        rc = ASPF_M4_ERR_UNSUPPORTED;
                        ready = NO;
                    }
                }
                if (ready && has_mats) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        if (ASPF_RESPONDS(fi, setWorldToViewMatrix:) &&
                            ASPF_RESPONDS(fi, setViewToClipMatrix:)) {
                            simd_float4x4 w2v;
                            simd_float4x4 v2c;
                            memcpy(&w2v, params->world_to_view, sizeof(w2v));
                            memcpy(&v2c, params->view_to_clip, sizeof(v2c));
                            fi.worldToViewMatrix = w2v;
                            fi.viewToClipMatrix = v2c;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "frame interpolator camera matrix setters unavailable");
                            rc = ASPF_M4_ERR_UNSUPPORTED;
                            ready = NO;
                        }
                    ASPF_MTL_AVAIL_POP } else {
                        aspf_write_err_cstr(err, err_cap, "frame interpolator camera matrices require macOS 27.0+");
                        rc = ASPF_M4_ERR_UNSUPPORTED;
                        ready = NO;
                    }
                }
                if (ready) {
                    fi.colorTexture = color;
                    fi.prevColorTexture = prev_color;
                    fi.depthTexture = depth;
                    fi.motionTexture = motion;
                    fi.uiTexture = ui;
                    fi.outputTexture = output;
                    fi.fence = fence;
                    fi.deltaTime = params->delta_time;
                    fi.nearPlane = params->near_plane;
                    fi.farPlane = params->far_plane;
                    fi.fieldOfView = params->field_of_view_deg;
                    fi.aspectRatio = params->aspect_ratio;
                    fi.jitterOffsetX = params->jitter_offset_x;
                    fi.jitterOffsetY = params->jitter_offset_y;
                    fi.motionVectorScaleX = params->motion_vector_scale_x;
                    fi.motionVectorScaleY = params->motion_vector_scale_y;
                    fi.shouldResetHistory = (params->flags & (1u << 0)) != 0u;
                    fi.depthReversed = (params->flags & (1u << 1)) != 0u;
                    fi.uiTextureComposited = (params->flags & (1u << 2)) != 0u;
                    [fi encodeToCommandBuffer:cb];
                    rc = ASPF_M4_ERR_OK;
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTL4FXFrameInterpolator encode");
                rc = ASPF_M4_ERR_FAILED;
            }
            @try {
                fi.colorTexture = nil;
                fi.prevColorTexture = nil;
                fi.depthTexture = nil;
                fi.motionTexture = nil;
                fi.uiTexture = nil;
                if (set_distortion) {
                    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                        fi.distortionTexture = nil;
                    ASPF_MTL_AVAIL_POP }
                }
                fi.outputTexture = nil;
                fi.fence = nil;
            } @catch (NSException *ex) {
                (void)ex;
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXFrameInterpolator requires macOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

#else

int32_t aspf_mtl4fx_supports_temporal(aspf_mtl_t dev) { (void)dev; return 0; }
int32_t aspf_mtl4fx_temporal_new(
    aspf_mtl_t dev, aspf_mtl_t compiler, const aspf_mtl4fx_temporal_desc_t *desc,
    aspf_mtl_t *out_scaler, char *err, uint32_t err_cap
) {
    (void)dev; (void)compiler; (void)desc;
    if (out_scaler != NULL) { *out_scaler = 0u; }
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_temporal_usages(aspf_mtl_t scaler, aspf_mtl4fx_temporal_usages_t *out) {
    (void)scaler;
    if (out != NULL) { memset(out, 0, sizeof(*out)); }
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_temporal_encode(
    aspf_mtl_t scaler, aspf_mtl_t cb, const aspf_mtl4fx_temporal_encode_t *params,
    char *err, uint32_t err_cap
) {
    (void)scaler; (void)cb; (void)params;
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_supports_temporal_denoised(aspf_mtl_t dev) { (void)dev; return 0; }
int32_t aspf_mtl4fx_temporal_denoised_new(
    aspf_mtl_t dev, aspf_mtl_t compiler, const aspf_mtl4fx_denoised_desc_t *desc,
    aspf_mtl_t *out_scaler, char *err, uint32_t err_cap
) {
    (void)dev; (void)compiler; (void)desc;
    if (out_scaler != NULL) { *out_scaler = 0u; }
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_temporal_denoised_usages(aspf_mtl_t scaler, aspf_mtl4fx_denoised_usages_t *out) {
    (void)scaler;
    if (out != NULL) { memset(out, 0, sizeof(*out)); }
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_temporal_denoised_encode(
    aspf_mtl_t scaler, aspf_mtl_t cb, const aspf_mtl4fx_denoised_encode_t *params,
    char *err, uint32_t err_cap
) {
    (void)scaler; (void)cb; (void)params;
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_supports_frame_interpolator(aspf_mtl_t dev) { (void)dev; return 0; }
int32_t aspf_mtl4fx_frame_interpolator_new(
    aspf_mtl_t dev, aspf_mtl_t compiler, const aspf_mtl4fx_frame_interp_desc_t *desc,
    aspf_mtl_t *out_interp, char *err, uint32_t err_cap
) {
    (void)dev; (void)compiler; (void)desc;
    if (out_interp != NULL) { *out_interp = 0u; }
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_frame_interpolator_usages(aspf_mtl_t interp, aspf_mtl4fx_frame_interp_usages_t *out) {
    (void)interp;
    if (out != NULL) { memset(out, 0, sizeof(*out)); }
    return ASPF_M4_ERR_UNSUPPORTED;
}
int32_t aspf_mtl4fx_frame_interpolator_encode(
    aspf_mtl_t interp, aspf_mtl_t cb, const aspf_mtl4fx_frame_interp_encode_t *params,
    char *err, uint32_t err_cap
) {
    (void)interp; (void)cb; (void)params;
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}

#endif

// ---------------------------------------------------------------------------
// v4 Additive Surface — Activity/QoS, W8 Metal 4 Selectors, Feedback & Sparse
// ---------------------------------------------------------------------------

// --- Process activity, thread QoS & logical CPU count ---

aspf_mtl_t aspf_mtl4_begin_latency_critical_activity(void) {
    @autoreleasepool {
        (void)pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0);
        NSActivityOptions opts = NSActivityUserInitiated | NSActivityLatencyCritical;
        id<NSObject> token = [[NSProcessInfo processInfo]
            beginActivityWithOptions:opts
                              reason:@"Port Factory latency-critical GPU and shader execution"];
        return aspf_wrap(token);
    }
}

void aspf_mtl4_end_activity(aspf_mtl_t token_h) {
    if (!aspf_handle_req_valid(token_h)) {
        return;
    }
    @autoreleasepool {
        id<NSObject> token = (id<NSObject>)CFBridgingRelease((const void *)(uintptr_t)token_h);
        if (token != nil) {
            [[NSProcessInfo processInfo] endActivity:token];
        }
    }
}

int32_t aspf_darwin_set_thread_qos(uint32_t qos_class, int32_t rel_priority) {
    qos_class_t qc;
    switch (qos_class) {
        case 0u: qc = QOS_CLASS_USER_INTERACTIVE; break;
        case 1u: qc = QOS_CLASS_USER_INITIATED; break;
        case 2u: qc = QOS_CLASS_DEFAULT; break;
        case 3u: qc = QOS_CLASS_UTILITY; break;
        case 4u: qc = QOS_CLASS_BACKGROUND; break;
        default: return -1;
    }
    if (rel_priority > 0 || rel_priority < QOS_MIN_RELATIVE_PRIORITY) {
        return -1;
    }
    return pthread_set_qos_class_self_np(qc, (int)rel_priority) == 0 ? 0 : -1;
}

uint32_t aspf_darwin_logical_cpu_count(void) {
    uint32_t n = 0u;
    size_t sz = sizeof(n);
    if (sysctlbyname("hw.logicalcpu", &n, &sz, NULL, 0) == 0 && n > 0u) {
        return n;
    }
    @autoreleasepool {
        NSUInteger pc = [[NSProcessInfo processInfo] processorCount];
        if (pc == 0) {
            return 1u;
        }
        return pc > UINT32_MAX ? UINT32_MAX : (uint32_t)pc;
    }
}

int32_t aspf_darwin_is_ios(void) {
#if !TARGET_OS_OSX && TARGET_OS_IPHONE
    return 1;
#else
    return 0;
#endif
}

// --- MTLDevice capability & timestamp calibration queries ---

int32_t aspf_mtl_device_sample_timestamps(aspf_mtl_t dev_h, uint64_t *out_cpu, uint64_t *out_gpu) {
    if (out_cpu != NULL) { *out_cpu = 0u; }
    if (out_gpu != NULL) { *out_gpu = 0u; }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || out_cpu == NULL || out_gpu == NULL) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (!ASPF_RESPONDS(dev, sampleTimestamps:gpuTimestamp:)) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    MTLTimestamp cpu_ts = 0;
    MTLTimestamp gpu_ts = 0;
    [dev sampleTimestamps:&cpu_ts gpuTimestamp:&gpu_ts];
    *out_cpu = (uint64_t)cpu_ts;
    *out_gpu = (uint64_t)gpu_ts;
    return ASPF_M4_ERR_OK;
}

uint32_t aspf_mtl_device_argument_buffers_support(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0u;
    }
    return (uint32_t)[dev argumentBuffersSupport];
}

uint32_t aspf_mtl_device_read_write_texture_support(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0u;
    }
    return (uint32_t)[dev readWriteTextureSupport];
}

uint64_t aspf_mtl_device_max_arg_buffer_sampler_count(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0u;
    }
    return (uint64_t)[dev maxArgumentBufferSamplerCount];
}

// --- File-backed MTLLibrary (newLibraryWithURL:) & serializer script NSData ---

aspf_mtl_t aspf_mtl_library_from_path(aspf_mtl_t dev_h, const char *path, char *err, uint32_t err_cap) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || !aspf_cstr_nonempty(path)) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice or empty library path");
        return 0u;
    }
    struct stat st;
    if (stat(path, &st) != 0 || !S_ISREG(st.st_mode)) {
        aspf_write_err_cstr(err, err_cap, "library file not found");
        return 0u;
    }
    @autoreleasepool {
        NSString *ns_path = [NSString stringWithUTF8String:path];
        if (ns_path == nil) {
            aspf_write_err_cstr(err, err_cap, "invalid UTF-8 library path");
            return 0u;
        }
        NSError *ns_err = nil;
        id<MTLLibrary> lib = nil;
        @try {
            NSURL *url = [NSURL fileURLWithPath:ns_path];
            lib = [dev newLibraryWithURL:url error:&ns_err];
            if (lib == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "newLibraryWithURL failed");
            }
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newLibraryWithURL");
            lib = nil;
        }
        return aspf_wrap(lib);
    }
}

aspf_mtl_t aspf_mtl4_serializer_script_data(aspf_mtl_t ser_h, char *err, uint32_t err_cap) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4PipelineDataSetSerializer> ser = (id<MTL4PipelineDataSetSerializer>)aspf_unwrap(ser_h);
        if (ser == nil) {
            aspf_write_err_cstr(err, err_cap, "null serializer");
            return 0u;
        }
        @autoreleasepool {
            NSError *ns_err = nil;
            NSData *data = nil;
            @try {
                data = [ser serializeAsPipelinesScriptWithError:&ns_err];
                if (data == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "serializeAsPipelinesScriptWithError failed");
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "serializeAsPipelinesScriptWithError");
                data = nil;
            }
            return aspf_wrap(data);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0u;
}

uint64_t aspf_mtl_data_length(aspf_mtl_t data_h) {
    id obj = aspf_unwrap(data_h);
    if (obj == nil || ![obj isKindOfClass:[NSData class]]) {
        return 0u;
    }
    return (uint64_t)[(NSData *)obj length];
}

int32_t aspf_mtl_data_copy(aspf_mtl_t data_h, uint8_t *dst, uint64_t len) {
    id obj = aspf_unwrap(data_h);
    if (obj == nil || ![obj isKindOfClass:[NSData class]]) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    NSData *data = (NSData *)obj;
    if (len > (uint64_t)[data length]) {
        return ASPF_M4_ERR_OUT_OF_BOUNDS;
    }
    if (len == 0u) {
        return ASPF_M4_ERR_OK;
    }
    if (dst == NULL) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    [data getBytes:dst length:(NSUInteger)len];
    return ASPF_M4_ERR_OK;
}

// --- Async MTL4CommitFeedback (GPUStartTime, GPUEndTime, async error) ---

@interface AspfCommitFeedbackBox : NSObject {
@public
    _Atomic uint32_t state; // 0=pending, 1=writing, 2=ready
    uint32_t has_error;
    double gpu_start_time;
    double gpu_end_time;
    NSString *error_str;
}
@end

@implementation AspfCommitFeedbackBox
@end

static inline AspfCommitFeedbackBox *aspf_unwrap_feedback(aspf_mtl_t h) {
    id obj = aspf_unwrap(h);
    if (obj == nil || ![obj isKindOfClass:[AspfCommitFeedbackBox class]]) {
        return nil;
    }
    return (AspfCommitFeedbackBox *)obj;
}

aspf_mtl_t aspf_mtl4_commit_feedback_new(void) {
    @autoreleasepool {
        AspfCommitFeedbackBox *box = [AspfCommitFeedbackBox new];
        if (box == nil) {
            return 0u;
        }
        atomic_init(&box->state, 0u);
        box->has_error = 0u;
        box->gpu_start_time = 0.0;
        box->gpu_end_time = 0.0;
        box->error_str = nil;
        return aspf_wrap(box);
    }
}

int32_t aspf_mtl4_queue_commit_with_feedback(
    aspf_mtl_t q_h, const aspf_mtl_t *cbs, uint32_t count,
    uint64_t optional_inflight_atomic_addr,
    uint64_t optional_signal_sem,
    aspf_mtl_t optional_feedback_h
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0u) {
            return -1;
        }
        if ((optional_inflight_atomic_addr != 0u && (optional_inflight_atomic_addr & 7u) != 0u) ||
            !aspf_handle_opt_valid(optional_signal_sem) ||
            !aspf_handle_opt_valid(optional_feedback_h)) {
            return -1;
        }
        @autoreleasepool {
            MTL4CommitOptions *opts = nil;
            AspfAtomicBox *inflight_box = optional_inflight_atomic_addr != 0u
                ? aspf_unwrap_atomic(optional_inflight_atomic_addr) : nil;
            dispatch_semaphore_t sem = optional_signal_sem != 0u
                ? (dispatch_semaphore_t)aspf_unwrap(optional_signal_sem) : nil;
            AspfCommitFeedbackBox *fb_box = nil;
            if (optional_feedback_h != 0u) {
                fb_box = aspf_unwrap_feedback(optional_feedback_h);
                if (fb_box == nil) {
                    return -1;
                }
            }
            if (inflight_box != nil || sem != nil || fb_box != nil) {
                opts = [MTL4CommitOptions new];
                if (opts == nil) {
                    return -1;
                }
                [opts addFeedbackHandler:^(id<MTL4CommitFeedback> feedback) {
                    if (fb_box != nil) {
                        uint32_t expected = 0u;
                        if (atomic_compare_exchange_strong_explicit(
                                &fb_box->state, &expected, 1u,
                                memory_order_acq_rel, memory_order_acquire)) {
                            fb_box->gpu_start_time = feedback != nil ? (double)feedback.GPUStartTime : 0.0;
                            fb_box->gpu_end_time = feedback != nil ? (double)feedback.GPUEndTime : 0.0;
                            NSError *err_obj = feedback != nil ? feedback.error : nil;
                            if (err_obj != nil) {
                                fb_box->has_error = 1u;
                                fb_box->error_str = [[err_obj localizedDescription] copy];
                            } else {
                                fb_box->has_error = 0u;
                                fb_box->error_str = nil;
                            }
                            atomic_store_explicit(&fb_box->state, 2u, memory_order_release);
                        }
                    }
                    if (inflight_box != nil) {
                        atomic_fetch_sub_explicit(&inflight_box->value, 1u, memory_order_seq_cst);
                    }
                    if (sem != nil) {
                        dispatch_semaphore_signal(sem);
                    }
                }];
            }
            aspf_queue_drain_async(q);
            return aspf_mtl4_commit_impl(q, cbs, count, opts, NULL, 0) ? 0 : -1;
        }
    ASPF_MTL_AVAIL_POP }
    return -1;
}

int32_t aspf_mtl4_commit_feedback_read(
    aspf_mtl_t fb_h, aspf_mtl4_commit_feedback_t *out, char *err, uint32_t err_cap
) {
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (err != NULL && err_cap > 0u) {
        err[0] = '\0';
    }
    if (out == NULL || !aspf_handle_req_valid(fb_h)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    @autoreleasepool {
        AspfCommitFeedbackBox *box = aspf_unwrap_feedback(fb_h);
        if (box == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        uint32_t st = atomic_load_explicit(&box->state, memory_order_acquire);
        if (st != 2u) {
            out->done = 0u;
            return ASPF_M4_ERR_OK;
        }
        out->done = 1u;
        out->has_error = box->has_error;
        out->gpu_start_time = box->gpu_start_time;
        out->gpu_end_time = box->gpu_end_time;
        if (box->has_error != 0u && box->error_str != nil) {
            aspf_write_err_cstr(err, err_cap, [box->error_str UTF8String]);
        }
        return ASPF_M4_ERR_OK;
    }
}

// --- Function constants, specialized function descriptors & static linking ---

static size_t aspf_mtl_data_type_min_bytes(uint32_t dt) {
    switch ((MTLDataType)(NSUInteger)dt) {
        case MTLDataTypeBool:
        case MTLDataTypeChar:
        case MTLDataTypeUChar: return 1u;
        case MTLDataTypeBool2:
        case MTLDataTypeChar2:
        case MTLDataTypeUChar2: return 2u;
        case MTLDataTypeBool3:
        case MTLDataTypeChar3:
        case MTLDataTypeUChar3: return 3u;
        case MTLDataTypeBool4:
        case MTLDataTypeChar4:
        case MTLDataTypeUChar4: return 4u;
        case MTLDataTypeHalf:
        case MTLDataTypeShort:
        case MTLDataTypeUShort: return 2u;
        case MTLDataTypeHalf2:
        case MTLDataTypeShort2:
        case MTLDataTypeUShort2: return 4u;
        case MTLDataTypeHalf3:
        case MTLDataTypeShort3:
        case MTLDataTypeUShort3: return 6u;
        case MTLDataTypeHalf4:
        case MTLDataTypeShort4:
        case MTLDataTypeUShort4: return 8u;
        case MTLDataTypeFloat:
        case MTLDataTypeInt:
        case MTLDataTypeUInt: return 4u;
        case MTLDataTypeFloat2:
        case MTLDataTypeInt2:
        case MTLDataTypeUInt2: return 8u;
        case MTLDataTypeFloat3:
        case MTLDataTypeInt3:
        case MTLDataTypeUInt3: return 12u;
        case MTLDataTypeFloat4:
        case MTLDataTypeInt4:
        case MTLDataTypeUInt4: return 16u;
        case MTLDataTypeLong:
        case MTLDataTypeULong: return 8u;
        case MTLDataTypeLong2:
        case MTLDataTypeULong2: return 16u;
        case MTLDataTypeLong3:
        case MTLDataTypeULong3: return 24u;
        case MTLDataTypeLong4:
        case MTLDataTypeULong4: return 32u;
        default: return 0u;
    }
}

aspf_mtl_t aspf_mtl_fn_constants_new(void) {
    @autoreleasepool {
        return aspf_wrap([MTLFunctionConstantValues new]);
    }
}

int32_t aspf_mtl_fn_constants_set_index(
    aspf_mtl_t fc_h, const uint8_t *bytes, uint64_t len, uint32_t data_type, uint32_t index
) {
    id obj = aspf_unwrap(fc_h);
    size_t need = aspf_mtl_data_type_min_bytes(data_type);
    if (obj == nil || !aspf_is_fn_constants(obj) ||
        bytes == NULL || need == 0u || len < (uint64_t)need) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    @try {
        [(MTLFunctionConstantValues *)obj setConstantValue:bytes
                                                      type:(MTLDataType)(NSUInteger)data_type
                                                   atIndex:(NSUInteger)index];
        return ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        return ASPF_M4_ERR_FAILED;
    }
}

int32_t aspf_mtl_fn_constants_set_name(
    aspf_mtl_t fc_h, const uint8_t *bytes, uint64_t len, uint32_t data_type, const char *name
) {
    id obj = aspf_unwrap(fc_h);
    size_t need = aspf_mtl_data_type_min_bytes(data_type);
    if (obj == nil || !aspf_is_fn_constants(obj) ||
        bytes == NULL || need == 0u || len < (uint64_t)need || !aspf_cstr_nonempty(name)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    @autoreleasepool {
        NSString *ns_name = aspf_nsstr_opt(name);
        if (ns_name == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        @try {
            [(MTLFunctionConstantValues *)obj setConstantValue:bytes
                                                          type:(MTLDataType)(NSUInteger)data_type
                                                      withName:ns_name];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    }
}

void aspf_mtl_fn_constants_reset(aspf_mtl_t fc_h) {
    id obj = aspf_unwrap(fc_h);
    if (obj != nil && aspf_is_fn_constants(obj)) {
        [(MTLFunctionConstantValues *)obj reset];
    }
}

aspf_mtl_t aspf_mtl4_lib_fn_desc_new(aspf_mtl_t lib_h, const char *fn_name, char *err, uint32_t err_cap) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if (lib == nil || !aspf_cstr_nonempty(fn_name)) {
            aspf_write_err_cstr(err, err_cap, "null MTLLibrary or empty function name");
            return 0u;
        }
        @autoreleasepool {
            NSString *ns_name = aspf_nsstr_opt(fn_name);
            if (ns_name == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 function name");
                return 0u;
            }
            MTL4LibraryFunctionDescriptor *d = [MTL4LibraryFunctionDescriptor new];
            if (d == nil) {
                aspf_write_err_cstr(err, err_cap, "MTL4LibraryFunctionDescriptor allocation failed");
                return 0u;
            }
            d.library = lib;
            d.name = ns_name;
            return aspf_wrap(d);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0u;
}

aspf_mtl_t aspf_mtl4_specialized_fn_desc_new(
    aspf_mtl_t lib_h, const char *fn_name, const char *specialized_name_opt,
    aspf_mtl_t fn_constants_opt, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if (lib == nil || !aspf_cstr_nonempty(fn_name) || !aspf_handle_opt_valid(fn_constants_opt)) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4SpecializedFunctionDescriptor arguments");
            return 0u;
        }
        @autoreleasepool {
            MTLFunctionConstantValues *fc = nil;
            if (fn_constants_opt != 0u) {
                id obj = aspf_unwrap(fn_constants_opt);
                if (obj == nil || !aspf_is_fn_constants(obj)) {
                    aspf_write_err_cstr(err, err_cap, "invalid MTLFunctionConstantValues handle");
                    return 0u;
                }
                fc = (MTLFunctionConstantValues *)obj;
            }
            NSString *ns_name = aspf_nsstr_opt(fn_name);
            if (ns_name == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid UTF-8 function name");
                return 0u;
            }
            MTL4LibraryFunctionDescriptor *base = [MTL4LibraryFunctionDescriptor new];
            MTL4SpecializedFunctionDescriptor *spec = [MTL4SpecializedFunctionDescriptor new];
            if (base == nil || spec == nil) {
                aspf_write_err_cstr(err, err_cap, "MTL4SpecializedFunctionDescriptor allocation failed");
                return 0u;
            }
            base.library = lib;
            base.name = ns_name;
            spec.functionDescriptor = base;
            if (aspf_cstr_nonempty(specialized_name_opt)) {
                NSString *sn = aspf_nsstr_opt(specialized_name_opt);
                if (sn == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 specialized function name");
                    return 0u;
                }
                spec.specializedName = sn;
            }
            if (fc != nil) {
                spec.constantValues = fc;
            }
            return aspf_wrap(spec);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0u;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static NSArray<MTL4FunctionDescriptor *> *aspf_collect_fn_descs(
    const aspf_mtl_t *handles, uint32_t count, char *err, uint32_t err_cap
) {
    if (count == 0u) {
        return nil;
    }
    if (handles == NULL || count > 4096u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTL4FunctionDescriptor array");
        return nil;
    }
    NSMutableArray<MTL4FunctionDescriptor *> *arr = [NSMutableArray arrayWithCapacity:(NSUInteger)count];
    for (uint32_t i = 0u; i < count; ++i) {
        id obj = aspf_unwrap(handles[i]);
        if (obj == nil || ![obj isKindOfClass:[MTL4FunctionDescriptor class]]) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FunctionDescriptor handle in array");
            return nil;
        }
        [arr addObject:(MTL4FunctionDescriptor *)obj];
    }
    return arr;
}

aspf_mtl_t aspf_mtl4_static_linking_new(
    const aspf_mtl_t *fn_descs, uint32_t fn_count,
    const aspf_mtl_t *private_fn_descs, uint32_t private_count,
    char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @autoreleasepool {
            MTL4StaticLinkingDescriptor *ld = [MTL4StaticLinkingDescriptor new];
            if (ld == nil) {
                aspf_write_err_cstr(err, err_cap, "MTL4StaticLinkingDescriptor allocation failed");
                return 0u;
            }
            if (fn_count > 0u) {
                NSArray<MTL4FunctionDescriptor *> *pub_arr = aspf_collect_fn_descs(fn_descs, fn_count, err, err_cap);
                if (pub_arr == nil) {
                    return 0u;
                }
                ld.functionDescriptors = pub_arr;
            }
            if (private_count > 0u) {
                NSArray<MTL4FunctionDescriptor *> *priv_arr = aspf_collect_fn_descs(private_fn_descs, private_count, err, err_cap);
                if (priv_arr == nil) {
                    return 0u;
                }
                ld.privateFunctionDescriptors = priv_arr;
            }
            return aspf_wrap(ld);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0u;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static id<MTLDevice> aspf_fn_desc_device(MTL4FunctionDescriptor *fd) {
    MTL4FunctionDescriptor *cur = fd;
    for (int depth = 0; depth < 4 && cur != nil; ++depth) {
        if ([cur isKindOfClass:[MTL4LibraryFunctionDescriptor class]]) {
            return ((MTL4LibraryFunctionDescriptor *)cur).library.device;
        }
        if ([cur isKindOfClass:[MTL4SpecializedFunctionDescriptor class]]) {
            cur = ((MTL4SpecializedFunctionDescriptor *)cur).functionDescriptor;
            continue;
        }
        break;
    }
    return nil;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static MTL4FunctionDescriptor *aspf_unwrap_fn_desc(aspf_mtl_t h) {
    id obj = aspf_unwrap(h);
    if (obj == nil || ![obj isKindOfClass:[MTL4FunctionDescriptor class]]) {
        return nil;
    }
    return (MTL4FunctionDescriptor *)obj;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static MTL4StaticLinkingDescriptor *aspf_unwrap_static_linking(aspf_mtl_t h) {
    id obj = aspf_unwrap(h);
    if (obj == nil || ![obj isKindOfClass:[MTL4StaticLinkingDescriptor class]]) {
        return nil;
    }
    return (MTL4StaticLinkingDescriptor *)obj;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static NSArray<id<MTL4Archive>> *aspf_collect_archives(
    const aspf_mtl_t *archives, uint32_t count, char *err, uint32_t err_cap, BOOL *ok_out
) {
    *ok_out = YES;
    if (count == 0u) {
        return nil;
    }
    if (archives == NULL || count > 1024u) {
        aspf_write_err_cstr(err, err_cap, "invalid lookup archive array");
        *ok_out = NO;
        return nil;
    }
    NSMutableArray<id<MTL4Archive>> *arr = [NSMutableArray arrayWithCapacity:(NSUInteger)count];
    for (uint32_t i = 0u; i < count; ++i) {
        if (archives[i] == 0u) {
            continue;
        }
        if (!aspf_handle_req_valid(archives[i])) {
            aspf_write_err_cstr(err, err_cap, "misaligned lookup archive handle");
            *ok_out = NO;
            return nil;
        }
        id<MTL4Archive> a = (id<MTL4Archive>)aspf_unwrap(archives[i]);
        if (a != nil) {
            [arr addObject:a];
        }
    }
    return arr.count > 0 ? arr : nil;
}

// --- v4 PSO creation (MTL4FunctionDescriptor + MTL4StaticLinkingDescriptor + multi-archive) ---

aspf_mtl_t aspf_mtl4_compute_pso_new_v4_ex(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t fn_desc_h, aspf_mtl_t static_linking_opt,
    uint32_t max_call_stack_depth, const aspf_mtl4_compute_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        if (!aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(serializer_opt) ||
            !aspf_handle_req_valid(fn_desc_h) || !aspf_handle_opt_valid(static_linking_opt) ||
            opts == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid compute PSO v4 arguments");
            return 0u;
        }
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        MTL4FunctionDescriptor *fn_desc = aspf_unwrap_fn_desc(fn_desc_h);
        if (fn_desc == nil) {
            aspf_write_err_cstr(err, err_cap, "invalid compute MTL4FunctionDescriptor");
            return 0u;
        }
        MTL4StaticLinkingDescriptor *linking = nil;
        if (static_linking_opt != 0u) {
            linking = aspf_unwrap_static_linking(static_linking_opt);
            if (linking == nil) {
                aspf_write_err_cstr(err, err_cap, "invalid MTL4StaticLinkingDescriptor");
                return 0u;
            }
        }
        if (opts->persistent_kernel != 0 && opts->forward_progress == 1) {
            aspf_write_err_cstr(err, err_cap, "optimizeForPersistentKernel cannot be combined with forwardProgressUsage=Weak");
            return 0u;
        }
        if (opts->support_icb > 1u) {
            aspf_write_err_cstr(err, err_cap, "invalid compute PSO support_icb (> 1)");
            return 0u;
        }
        BOOL has_req_tg = (opts->req_tg_x != 0u || opts->req_tg_y != 0u || opts->req_tg_z != 0u);
        if (has_req_tg && (opts->req_tg_x == 0u || opts->req_tg_y == 0u || opts->req_tg_z == 0u)) {
            aspf_write_err_cstr(err, err_cap, "requiredThreadsPerThreadgroup dimensions must all be zero or all non-zero");
            return 0u;
        }
        @autoreleasepool {
            BOOL arc_ok = YES;
            NSArray<id<MTL4Archive>> *arc_arr = aspf_collect_archives(archives, archive_count, err, err_cap, &arc_ok);
            if (!arc_ok || (compiler == nil && arc_arr == nil)) {
                if (arc_ok) {
                    aspf_write_err_cstr(err, err_cap, "compute PSO v4 requires compiler or at least one archive");
                }
                return 0u;
            }
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return 0u;
            }
            id<MTLComputePipelineState> pso = nil;
            NSError *ns_err = nil;
            BOOL ready = YES;
            @try {
                MTL4ComputePipelineDescriptor *desc = [MTL4ComputePipelineDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4ComputePipelineDescriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    desc.computeFunctionDescriptor = fn_desc;
                    if (linking != nil) {
                        desc.staticLinkingDescriptor = linking;
                    }
                    if (opts->max_total_threads_per_tg > 0u) {
                        desc.maxTotalThreadsPerThreadgroup = (NSUInteger)opts->max_total_threads_per_tg;
                    }
                    if (has_req_tg) {
                        desc.requiredThreadsPerThreadgroup = MTLSizeMake(
                            (NSUInteger)opts->req_tg_x, (NSUInteger)opts->req_tg_y, (NSUInteger)opts->req_tg_z);
                    }
                    desc.threadGroupSizeIsMultipleOfThreadExecutionWidth = opts->tg_size_mult_exec_width != 0u;
                    desc.supportBinaryLinking = opts->support_binary_link != 0u;
                    desc.supportIndirectCommandBuffers = (MTL4IndirectCommandBufferSupportState)(NSInteger)opts->support_icb;
                    aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : aspf_fn_desc_device(fn_desc), label);
                    if (opts->forward_progress >= 0) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if ([desc respondsToSelector:@selector(setForwardProgressUsage:)]) {
                                desc.forwardProgressUsage = (MTLForwardProgressUsage)(NSInteger)opts->forward_progress;
                            } else {
                                aspf_write_err_cstr(err, err_cap, "setForwardProgressUsage: unavailable");
                                ready = NO;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            aspf_write_err_cstr(err, err_cap, "forwardProgressUsage requires macOS 27.0 / iOS 27.0+");
                            ready = NO;
                        }
                    }
                    if (ready && opts->contention_relief >= 0) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if ([desc respondsToSelector:@selector(setContentionRelief:)]) {
                                desc.contentionRelief = (MTLContentionRelief)(NSInteger)opts->contention_relief;
                            } else {
                                aspf_write_err_cstr(err, err_cap, "setContentionRelief: unavailable");
                                ready = NO;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            aspf_write_err_cstr(err, err_cap, "contentionRelief requires macOS 27.0 / iOS 27.0+");
                            ready = NO;
                        }
                    }
                    if (ready && opts->persistent_kernel != 0) {
                        if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
                            if ([desc respondsToSelector:@selector(setOptimizeForPersistentKernel:)]) {
                                desc.optimizeForPersistentKernel = YES;
                            } else {
                                aspf_write_err_cstr(err, err_cap, "setOptimizeForPersistentKernel: unavailable");
                                ready = NO;
                            }
                        ASPF_MTL_AVAIL_POP } else {
                            aspf_write_err_cstr(err, err_cap, "optimizeForPersistentKernel requires macOS 27.0 / iOS 27.0+");
                            ready = NO;
                        }
                    }
                }
                if (ready) {
                    MTL4PipelineStageDynamicLinkingDescriptor *dyn_linking = nil;
                    if (max_call_stack_depth > 0u) {
                        dyn_linking = [MTL4PipelineStageDynamicLinkingDescriptor new];
                        if (dyn_linking == nil) {
                            aspf_write_err_cstr(err, err_cap, "MTL4PipelineStageDynamicLinkingDescriptor allocation failed");
                            ready = NO;
                        } else {
                            dyn_linking.maxCallStackDepth = (NSUInteger)max_call_stack_depth;
                        }
                    }
                    if (ready && compiler != nil) {
                        MTL4CompilerTaskOptions *task_opts = nil;
                        if (arc_arr != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            if (task_opts == nil) {
                                aspf_write_err_cstr(err, err_cap, "MTL4CompilerTaskOptions allocation failed");
                                ready = NO;
                            } else {
                                task_opts.lookupArchives = arc_arr;
                            }
                        }
                        if (ready) {
                            if (dyn_linking != nil) {
                                pso = [compiler newComputePipelineStateWithDescriptor:desc dynamicLinkingDescriptor:dyn_linking compilerTaskOptions:task_opts error:&ns_err];
                            } else {
                                pso = [compiler newComputePipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                            }
                        }
                    } else if (ready) {
                        for (id<MTL4Archive> a in arc_arr) {
                            NSError *a_err = nil;
                            if (dyn_linking != nil) {
                                pso = [a newComputePipelineStateWithDescriptor:desc dynamicLinkingDescriptor:dyn_linking error:&a_err];
                            } else {
                                pso = [a newComputePipelineStateWithDescriptor:desc error:&a_err];
                            }
                            if (pso != nil) {
                                break;
                            }
                            if (a_err != nil) {
                                ns_err = a_err;
                            }
                        }
                    }
                    if (ready && pso == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newComputePipelineStateWithDescriptor (v4) failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newComputePipelineStateWithDescriptor (v4)");
                pso = nil;
            }
            return aspf_wrap(pso);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0u;
}

aspf_mtl_t aspf_mtl4_compute_pso_new_v4(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t fn_desc_h, aspf_mtl_t static_linking_opt,
    const aspf_mtl4_compute_pso_opts_t *opts, const char *label, char *err, uint32_t err_cap
) {
    return aspf_mtl4_compute_pso_new_v4_ex(
        compiler_opt, archives, archive_count, serializer_opt,
        fn_desc_h, static_linking_opt, 0u, opts, label, err, err_cap
    );
}

aspf_mtl_t aspf_mtl4_render_pso_new_v4(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t vs_fn_desc_h, aspf_mtl_t fs_fn_desc_opt,
    aspf_mtl_t vs_static_linking_opt, aspf_mtl_t fs_static_linking_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_v3_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts, const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        if (!aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(serializer_opt) ||
            !aspf_handle_req_valid(vs_fn_desc_h) || !aspf_handle_opt_valid(fs_fn_desc_opt) ||
            !aspf_handle_opt_valid(vs_static_linking_opt) || !aspf_handle_opt_valid(fs_static_linking_opt) ||
            opts == NULL || attr_count > 31u || layout_count > 31u || color_count > 8u ||
            (attr_count > 0u && attrs == NULL) || (layout_count > 0u && layouts == NULL) ||
            (color_count > 0u && colors == NULL)) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO v4 arguments");
            return 0u;
        }
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        MTL4FunctionDescriptor *vs_fd = aspf_unwrap_fn_desc(vs_fn_desc_h);
        MTL4FunctionDescriptor *fs_fd = fs_fn_desc_opt != 0u ? aspf_unwrap_fn_desc(fs_fn_desc_opt) : nil;
        MTL4StaticLinkingDescriptor *vs_link = vs_static_linking_opt != 0u ? aspf_unwrap_static_linking(vs_static_linking_opt) : nil;
        MTL4StaticLinkingDescriptor *fs_link = fs_static_linking_opt != 0u ? aspf_unwrap_static_linking(fs_static_linking_opt) : nil;
        if (vs_fd == nil || (fs_fn_desc_opt != 0u && fs_fd == nil) ||
            (vs_static_linking_opt != 0u && vs_link == nil) ||
            (fs_static_linking_opt != 0u && fs_link == nil)) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO v4 function or linking descriptor");
            return 0u;
        }
        for (uint32_t i = 0u; i < attr_count; ++i) {
            if (attrs[i].index >= 31u || attrs[i].buffer_index >= 31u) {
                aspf_write_err_cstr(err, err_cap, "vertex attribute index or buffer_index >= 31");
                return 0u;
            }
        }
        for (uint32_t i = 0u; i < layout_count; ++i) {
            if (layouts[i].buffer_index >= 31u || layouts[i].step_function > 2u ||
                (layouts[i].step_function == 0u && layouts[i].step_rate != 0u) ||
                (layouts[i].step_function != 0u && layouts[i].step_rate == 0u)) {
                aspf_write_err_cstr(err, err_cap, "invalid vertex layout descriptor");
                return 0u;
            }
        }
        if (opts->topology_class > 3u || opts->alpha_to_coverage > 1u || opts->alpha_to_one > 1u ||
            opts->rasterization_enabled > 1u || opts->color_mapping_state > 1u || opts->support_icb > 1u) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO v4 option enum value");
            return 0u;
        }
        for (uint32_t i = 0u; i < color_count; ++i) {
            if (colors[i].blend_enable > 2u) {
                aspf_write_err_cstr(err, err_cap, "invalid color attachment blend_enable (> 2)");
                return 0u;
            }
        }
        @autoreleasepool {
            BOOL arc_ok = YES;
            NSArray<id<MTL4Archive>> *arc_arr = aspf_collect_archives(archives, archive_count, err, err_cap, &arc_ok);
            if (!arc_ok || (compiler == nil && arc_arr == nil)) {
                if (arc_ok) {
                    aspf_write_err_cstr(err, err_cap, "render PSO v4 requires compiler or at least one archive");
                }
                return 0u;
            }
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return 0u;
            }
            id<MTLRenderPipelineState> pso = nil;
            NSError *ns_err = nil;
            BOOL ready = YES;
            @try {
                MTL4RenderPipelineDescriptor *desc = [MTL4RenderPipelineDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4RenderPipelineDescriptor allocation failed");
                    ready = NO;
                }
                if (ready) {
                    desc.vertexFunctionDescriptor = vs_fd;
                    if (fs_fd != nil) {
                        desc.fragmentFunctionDescriptor = fs_fd;
                    }
                    if (vs_link != nil) {
                        desc.vertexStaticLinkingDescriptor = vs_link;
                    }
                    if (fs_link != nil) {
                        desc.fragmentStaticLinkingDescriptor = fs_link;
                    }
                    if (attr_count > 0u || layout_count > 0u) {
                        MTLVertexDescriptor *vd = [MTLVertexDescriptor new];
                        for (uint32_t i = 0u; i < attr_count; ++i) {
                            MTLVertexAttributeDescriptor *ad = vd.attributes[attrs[i].index];
                            ad.format = (MTLVertexFormat)(NSUInteger)attrs[i].format;
                            ad.offset = (NSUInteger)attrs[i].offset;
                            ad.bufferIndex = (NSUInteger)attrs[i].buffer_index;
                        }
                        for (uint32_t i = 0u; i < layout_count; ++i) {
                            MTLVertexBufferLayoutDescriptor *ld = vd.layouts[layouts[i].buffer_index];
                            ld.stride = (NSUInteger)layouts[i].stride;
                            ld.stepFunction = (MTLVertexStepFunction)(NSUInteger)layouts[i].step_function;
                            ld.stepRate = (NSUInteger)layouts[i].step_rate;
                        }
                        desc.vertexDescriptor = vd;
                    }
                    for (uint32_t i = 0u; i < color_count; ++i) {
                        MTL4RenderPipelineColorAttachmentDescriptor *ca = desc.colorAttachments[i];
                        ca.pixelFormat = (MTLPixelFormat)(NSUInteger)colors[i].pixel_format;
                        ca.writeMask = (MTLColorWriteMask)(NSUInteger)colors[i].write_mask;
                        if (colors[i].blend_enable == 2u) {
                            ca.blendingState = MTL4BlendStateUnspecialized;
                        } else if (colors[i].blend_enable != 0u) {
                            ca.blendingState = MTL4BlendStateEnabled;
                            ca.rgbBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].rgb_op;
                            ca.alphaBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].alpha_op;
                            ca.sourceRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_rgb;
                            ca.destinationRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_rgb;
                            ca.sourceAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_alpha;
                            ca.destinationAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_alpha;
                        } else {
                            ca.blendingState = MTL4BlendStateDisabled;
                        }
                    }
                    desc.inputPrimitiveTopology = (MTLPrimitiveTopologyClass)(NSUInteger)opts->topology_class;
                    desc.rasterSampleCount = (NSUInteger)(opts->sample_count > 0u ? opts->sample_count : 1u);
                    desc.alphaToCoverageState = (MTL4AlphaToCoverageState)(NSInteger)opts->alpha_to_coverage;
                    desc.alphaToOneState = (MTL4AlphaToOneState)(NSInteger)opts->alpha_to_one;
                    desc.rasterizationEnabled = opts->rasterization_enabled != 0u;
                    desc.maxVertexAmplificationCount = (NSUInteger)(opts->max_vertex_amp > 0u ? opts->max_vertex_amp : 1u);
                    desc.colorAttachmentMappingState = (MTL4LogicalToPhysicalColorAttachmentMappingState)(NSInteger)opts->color_mapping_state;
                    desc.supportIndirectCommandBuffers = (MTL4IndirectCommandBufferSupportState)(NSInteger)opts->support_icb;
                    desc.supportVertexBinaryLinking = opts->support_vs_binary_link != 0u;
                    desc.supportFragmentBinaryLinking = opts->support_fs_binary_link != 0u;
                    aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : aspf_fn_desc_device(vs_fd), label);
                }
                if (ready) {
                    if (compiler != nil) {
                        MTL4CompilerTaskOptions *task_opts = nil;
                        if (arc_arr != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            if (task_opts == nil) {
                                aspf_write_err_cstr(err, err_cap, "MTL4CompilerTaskOptions allocation failed");
                                ready = NO;
                            } else {
                                task_opts.lookupArchives = arc_arr;
                            }
                        }
                        if (ready) {
                            pso = [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                        }
                    } else {
                        for (id<MTL4Archive> a in arc_arr) {
                            NSError *a_err = nil;
                            pso = [a newRenderPipelineStateWithDescriptor:desc error:&a_err];
                            if (pso != nil) {
                                break;
                            }
                            if (a_err != nil) {
                                ns_err = a_err;
                            }
                        }
                    }
                    if (ready && pso == nil) {
                        aspf_write_err_ns(err, err_cap, ns_err, "newRenderPipelineStateWithDescriptor (v4) failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newRenderPipelineStateWithDescriptor (v4)");
                pso = nil;
            }
            return aspf_wrap(pso);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0u;
}

int32_t aspf_mtl4_mesh_pso_new_v4(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t obj_fn_desc_opt, aspf_mtl_t mesh_fn_desc_h,
    aspf_mtl_t fs_fn_desc_opt, aspf_mtl_t obj_static_linking_opt,
    aspf_mtl_t mesh_static_linking_opt, aspf_mtl_t fs_static_linking_opt,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_mesh_pso_opts_t *opts, const char *label,
    aspf_mtl_t *out_pso, char *err, uint32_t err_cap
) {
    if (out_pso != NULL) { *out_pso = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        if (out_pso == NULL || opts == NULL || color_count > 8u || (color_count > 0u && colors == NULL) ||
            !aspf_handle_opt_valid(compiler_opt) || !aspf_handle_opt_valid(serializer_opt) ||
            !aspf_handle_opt_valid(obj_fn_desc_opt) || !aspf_handle_req_valid(mesh_fn_desc_h) ||
            !aspf_handle_opt_valid(fs_fn_desc_opt) || !aspf_handle_opt_valid(obj_static_linking_opt) ||
            !aspf_handle_opt_valid(mesh_static_linking_opt) || !aspf_handle_opt_valid(fs_static_linking_opt)) {
            aspf_write_err_cstr(err, err_cap, "invalid mesh PSO v4 arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        MTL4FunctionDescriptor *obj_fd = obj_fn_desc_opt != 0u ? aspf_unwrap_fn_desc(obj_fn_desc_opt) : nil;
        MTL4FunctionDescriptor *mesh_fd = aspf_unwrap_fn_desc(mesh_fn_desc_h);
        MTL4FunctionDescriptor *fs_fd = fs_fn_desc_opt != 0u ? aspf_unwrap_fn_desc(fs_fn_desc_opt) : nil;
        MTL4StaticLinkingDescriptor *obj_link = obj_static_linking_opt != 0u ? aspf_unwrap_static_linking(obj_static_linking_opt) : nil;
        MTL4StaticLinkingDescriptor *mesh_link = mesh_static_linking_opt != 0u ? aspf_unwrap_static_linking(mesh_static_linking_opt) : nil;
        MTL4StaticLinkingDescriptor *fs_link = fs_static_linking_opt != 0u ? aspf_unwrap_static_linking(fs_static_linking_opt) : nil;
        if (mesh_fd == nil || (obj_fn_desc_opt != 0u && obj_fd == nil) ||
            (fs_fn_desc_opt != 0u && fs_fd == nil) ||
            (obj_static_linking_opt != 0u && obj_link == nil) ||
            (mesh_static_linking_opt != 0u && mesh_link == nil) ||
            (fs_static_linking_opt != 0u && fs_link == nil)) {
            aspf_write_err_cstr(err, err_cap, "invalid mesh PSO v4 function or linking descriptor");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        BOOL has_req_obj = (opts->req_object_tg_x != 0u || opts->req_object_tg_y != 0u || opts->req_object_tg_z != 0u);
        BOOL has_req_mesh = (opts->req_mesh_tg_x != 0u || opts->req_mesh_tg_y != 0u || opts->req_mesh_tg_z != 0u);
        if ((has_req_obj && (opts->req_object_tg_x == 0u || opts->req_object_tg_y == 0u || opts->req_object_tg_z == 0u)) ||
            (has_req_mesh && (opts->req_mesh_tg_x == 0u || opts->req_mesh_tg_y == 0u || opts->req_mesh_tg_z == 0u))) {
            aspf_write_err_cstr(err, err_cap, "mesh PSO required threadgroup dims must be all zero or all non-zero");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (fs_fd == nil && opts->rasterization_enabled != 0u) {
            for (uint32_t i = 0u; i < color_count; ++i) {
                if (colors[i].pixel_format != 0u) {
                    aspf_write_err_cstr(err, err_cap, "mesh PSO v4 requires a fragment function when rasterization is enabled with an active color attachment");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
        }
        @autoreleasepool {
            BOOL arc_ok = YES;
            NSArray<id<MTL4Archive>> *arc_arr = aspf_collect_archives(archives, archive_count, err, err_cap, &arc_ok);
            if (!arc_ok || (compiler == nil && arc_arr == nil)) {
                if (arc_ok) {
                    aspf_write_err_cstr(err, err_cap, "mesh PSO v4 requires compiler or at least one archive");
                }
                return ASPF_M4_ERR_INVALID_ARG;
            }
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return ASPF_M4_ERR_INVALID_ARG;
            }
            id<MTLRenderPipelineState> pso = nil;
            NSError *ns_err = nil;
            int32_t rc = ASPF_M4_ERR_FAILED;
            @try {
                MTL4MeshRenderPipelineDescriptor *desc = [MTL4MeshRenderPipelineDescriptor new];
                if (desc != nil) {
                    desc.meshFunctionDescriptor = mesh_fd;
                    if (obj_fd != nil) { desc.objectFunctionDescriptor = obj_fd; }
                    if (fs_fd != nil) { desc.fragmentFunctionDescriptor = fs_fd; }
                    if (obj_link != nil) { desc.objectStaticLinkingDescriptor = obj_link; }
                    if (mesh_link != nil) { desc.meshStaticLinkingDescriptor = mesh_link; }
                    if (fs_link != nil) { desc.fragmentStaticLinkingDescriptor = fs_link; }
                    if (opts->max_total_threads_per_object_tg > 0u) {
                        desc.maxTotalThreadsPerObjectThreadgroup = (NSUInteger)opts->max_total_threads_per_object_tg;
                    }
                    if (opts->max_total_threads_per_mesh_tg > 0u) {
                        desc.maxTotalThreadsPerMeshThreadgroup = (NSUInteger)opts->max_total_threads_per_mesh_tg;
                    }
                    if (has_req_obj) {
                        desc.requiredThreadsPerObjectThreadgroup = MTLSizeMake(
                            (NSUInteger)opts->req_object_tg_x, (NSUInteger)opts->req_object_tg_y, (NSUInteger)opts->req_object_tg_z);
                    }
                    if (has_req_mesh) {
                        desc.requiredThreadsPerMeshThreadgroup = MTLSizeMake(
                            (NSUInteger)opts->req_mesh_tg_x, (NSUInteger)opts->req_mesh_tg_y, (NSUInteger)opts->req_mesh_tg_z);
                    }
                    if (opts->payload_memory_length > 0u) {
                        desc.payloadMemoryLength = (NSUInteger)opts->payload_memory_length;
                    }
                    if (opts->max_total_tgs_per_mesh_grid > 0u) {
                        desc.maxTotalThreadgroupsPerMeshGrid = (NSUInteger)opts->max_total_tgs_per_mesh_grid;
                    }
                    desc.objectThreadgroupSizeIsMultipleOfThreadExecutionWidth = (opts->flags & (1u << 0)) != 0u;
                    desc.meshThreadgroupSizeIsMultipleOfThreadExecutionWidth = (opts->flags & (1u << 1)) != 0u;
                    desc.supportObjectBinaryLinking = (opts->flags & (1u << 2)) != 0u;
                    desc.supportMeshBinaryLinking = (opts->flags & (1u << 3)) != 0u;
                    desc.supportFragmentBinaryLinking = (opts->flags & (1u << 4)) != 0u;
                    desc.rasterSampleCount = (NSUInteger)(opts->raster_sample_count > 0u ? opts->raster_sample_count : 1u);
                    desc.alphaToCoverageState = (MTL4AlphaToCoverageState)(NSInteger)opts->alpha_to_coverage;
                    desc.alphaToOneState = (MTL4AlphaToOneState)(NSInteger)opts->alpha_to_one;
                    desc.rasterizationEnabled = opts->rasterization_enabled != 0u;
                    desc.maxVertexAmplificationCount = (NSUInteger)(opts->max_vertex_amp > 0u ? opts->max_vertex_amp : 1u);
                    desc.colorAttachmentMappingState = (MTL4LogicalToPhysicalColorAttachmentMappingState)(NSInteger)opts->color_mapping_state;
                    desc.supportIndirectCommandBuffers = (MTL4IndirectCommandBufferSupportState)(NSInteger)opts->support_icb;
                    for (uint32_t i = 0u; i < color_count; ++i) {
                        MTL4RenderPipelineColorAttachmentDescriptor *ca = desc.colorAttachments[i];
                        ca.pixelFormat = (MTLPixelFormat)(NSUInteger)colors[i].pixel_format;
                        ca.writeMask = (MTLColorWriteMask)(NSUInteger)colors[i].write_mask;
                        if (colors[i].blend_enable == 2u) {
                            ca.blendingState = MTL4BlendStateUnspecialized;
                        } else if (colors[i].blend_enable != 0u) {
                            ca.blendingState = MTL4BlendStateEnabled;
                            ca.rgbBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].rgb_op;
                            ca.alphaBlendOperation = (MTLBlendOperation)(NSUInteger)colors[i].alpha_op;
                            ca.sourceRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_rgb;
                            ca.destinationRGBBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_rgb;
                            ca.sourceAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].src_alpha;
                            ca.destinationAlphaBlendFactor = (MTLBlendFactor)(NSUInteger)colors[i].dst_alpha;
                        } else {
                            ca.blendingState = MTL4BlendStateDisabled;
                        }
                    }
                    aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : aspf_fn_desc_device(mesh_fd), label);
                    if (compiler != nil) {
                        MTL4CompilerTaskOptions *task_opts = nil;
                        if (arc_arr != nil) {
                            task_opts = [MTL4CompilerTaskOptions new];
                            task_opts.lookupArchives = arc_arr;
                        }
                        pso = [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                    } else {
                        for (id<MTL4Archive> a in arc_arr) {
                            NSError *a_err = nil;
                            pso = [a newRenderPipelineStateWithDescriptor:desc error:&a_err];
                            if (pso != nil) { break; }
                            if (a_err != nil) { ns_err = a_err; }
                        }
                    }
                    if (pso != nil) {
                        rc = ASPF_M4_ERR_OK;
                    } else {
                        aspf_write_err_ns(err, err_cap, ns_err, "newRenderPipelineStateWithDescriptor (mesh v4) failed");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newRenderPipelineStateWithDescriptor (mesh v4)");
                pso = nil;
                rc = ASPF_M4_ERR_FAILED;
            }
            if (rc == ASPF_M4_ERR_OK && pso != nil) {
                *out_pso = aspf_wrap(pso);
            }
            return rc;
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "Metal 4 mesh pipelines require macOS 26.0 / iOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

// --- Function handles & VFT / IFT population ---

aspf_mtl_t aspf_mtl_compute_pso_fn_handle_name(aspf_mtl_t pso_h, const char *name) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
        if (pso == nil || !aspf_cstr_nonempty(name) ||
            !ASPF_RESPONDS(pso, functionHandleWithName:)) {
            return 0u;
        }
        @autoreleasepool {
            NSString *ns_name = aspf_nsstr_opt(name);
            if (ns_name == nil) { return 0u; }
            @try {
                return aspf_wrap([pso functionHandleWithName:ns_name]);
            } @catch (NSException *ex) {
                (void)ex;
                return 0u;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

aspf_mtl_t aspf_mtl_compute_pso_fn_handle_binary(aspf_mtl_t pso_h, aspf_mtl_t bfn_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
        id<MTL4BinaryFunction> bfn = (id<MTL4BinaryFunction>)aspf_unwrap(bfn_h);
        if (pso == nil || bfn == nil ||
            !ASPF_RESPONDS(pso, functionHandleWithBinaryFunction:)) {
            return 0u;
        }
        @autoreleasepool {
            @try {
                return aspf_wrap([pso functionHandleWithBinaryFunction:bfn]);
            } @catch (NSException *ex) {
                (void)ex;
                return 0u;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

aspf_mtl_t aspf_mtl_render_pso_fn_handle_name(aspf_mtl_t pso_h, const char *name, uint32_t stage) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(pso_h);
        if (pso == nil || !aspf_cstr_nonempty(name) || stage == 0u || (stage & ~0x1Fu) != 0u ||
            !ASPF_RESPONDS(pso, functionHandleWithName:stage:)) {
            return 0u;
        }
        @autoreleasepool {
            NSString *ns_name = aspf_nsstr_opt(name);
            if (ns_name == nil) { return 0u; }
            @try {
                return aspf_wrap([pso functionHandleWithName:ns_name stage:(MTLRenderStages)(NSUInteger)stage]);
            } @catch (NSException *ex) {
                (void)ex;
                return 0u;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

aspf_mtl_t aspf_mtl_render_pso_fn_handle_binary(aspf_mtl_t pso_h, aspf_mtl_t bfn_h, uint32_t stage) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(pso_h);
        id<MTL4BinaryFunction> bfn = (id<MTL4BinaryFunction>)aspf_unwrap(bfn_h);
        if (pso == nil || bfn == nil || stage == 0u || (stage & ~0x1Fu) != 0u ||
            !ASPF_RESPONDS(pso, functionHandleWithBinaryFunction:stage:)) {
            return 0u;
        }
        @autoreleasepool {
            @try {
                return aspf_wrap([pso functionHandleWithBinaryFunction:bfn stage:(MTLRenderStages)(NSUInteger)stage]);
            } @catch (NSException *ex) {
                (void)ex;
                return 0u;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

uint32_t aspf_mtl_fn_handle_type(aspf_mtl_t fh_h) {
    id<MTLFunctionHandle> fh = (id<MTLFunctionHandle>)aspf_unwrap(fh_h);
    return fh != nil ? (uint32_t)[fh functionType] : 0u;
}

uint32_t aspf_mtl_fn_handle_name(aspf_mtl_t fh_h, char *buf, uint32_t cap) {
    if (buf != NULL && cap > 0u) { buf[0] = '\0'; }
    id<MTLFunctionHandle> fh = (id<MTLFunctionHandle>)aspf_unwrap(fh_h);
    if (fh == nil) { return 0u; }
    @autoreleasepool {
        NSString *name = [fh name];
        const char *utf8 = name != nil ? [name UTF8String] : NULL;
        if (utf8 == NULL) { return 0u; }
        size_t len = strlen(utf8);
        (void)aspf_copy_utf8_trunc(buf, cap, utf8, len);
        return len > UINT32_MAX ? UINT32_MAX : (uint32_t)len;
    }
}

int32_t aspf_mtl_vft_set_function(aspf_mtl_t vft_h, aspf_mtl_t fn_handle_opt, uint32_t index) {
    id<MTLVisibleFunctionTable> vft = (id<MTLVisibleFunctionTable>)aspf_unwrap(vft_h);
    if (vft == nil || !aspf_handle_opt_valid(fn_handle_opt)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLFunctionHandle> fh = fn_handle_opt != 0u ? (id<MTLFunctionHandle>)aspf_unwrap(fn_handle_opt) : nil;
    @try {
        [vft setFunction:fh atIndex:(NSUInteger)index];
        return ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        return ASPF_M4_ERR_FAILED;
    }
}

int32_t aspf_mtl_ift_set_function(aspf_mtl_t ift_h, aspf_mtl_t fn_handle_opt, uint32_t index) {
    id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(ift_h);
    if (ift == nil || !aspf_handle_opt_valid(fn_handle_opt)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLFunctionHandle> fh = fn_handle_opt != 0u ? (id<MTLFunctionHandle>)aspf_unwrap(fn_handle_opt) : nil;
    @try {
        [ift setFunction:fh atIndex:(NSUInteger)index];
        return ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        return ASPF_M4_ERR_FAILED;
    }
}

int32_t aspf_mtl_ift_set_buffer(aspf_mtl_t ift_h, aspf_mtl_t buf_opt, uint64_t offset, uint32_t index) {
    id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(ift_h);
    if (ift == nil || !aspf_handle_opt_valid(buf_opt)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLBuffer> buf = buf_opt != 0u ? (id<MTLBuffer>)aspf_unwrap(buf_opt) : nil;
    if (buf != nil && offset > (uint64_t)[buf length]) {
        return ASPF_M4_ERR_OUT_OF_BOUNDS;
    }
    @try {
        [ift setBuffer:buf offset:(NSUInteger)offset atIndex:(NSUInteger)index];
        return ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        return ASPF_M4_ERR_FAILED;
    }
}

int32_t aspf_mtl_ift_set_visible_function_table(aspf_mtl_t ift_h, aspf_mtl_t vft_opt, uint32_t buffer_index) {
    id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(ift_h);
    if (ift == nil || !aspf_handle_opt_valid(vft_opt)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    id<MTLVisibleFunctionTable> vft = vft_opt != 0u ? (id<MTLVisibleFunctionTable>)aspf_unwrap(vft_opt) : nil;
    @try {
        [ift setVisibleFunctionTable:vft atBufferIndex:(NSUInteger)buffer_index];
        return ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        return ASPF_M4_ERR_FAILED;
    }
}

int32_t aspf_mtl_ift_set_opaque_curve(aspf_mtl_t ift_h, uint32_t signature, uint32_t index) {
    id<MTLIntersectionFunctionTable> ift = (id<MTLIntersectionFunctionTable>)aspf_unwrap(ift_h);
    if (ift == nil || (signature & ~0x3FFu) != 0u) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (!ASPF_RESPONDS(ift, setOpaqueCurveIntersectionFunctionWithSignature:atIndex:)) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @try {
        [ift setOpaqueCurveIntersectionFunctionWithSignature:(MTLIntersectionFunctionSignature)(NSUInteger)signature
                                                     atIndex:(NSUInteger)index];
        return ASPF_M4_ERR_OK;
    } @catch (NSException *ex) {
        (void)ex;
        return ASPF_M4_ERR_FAILED;
    }
}

// --- Encoder indirect / object threadgroup memory ---

int32_t aspf_mtl4_render_enc_set_object_tg_mem(aspf_mtl_t enc_h, uint32_t length, uint32_t index) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || (length & 15u) != 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, setObjectThreadgroupMemoryLength:atIndex:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @try {
            [enc setObjectThreadgroupMemoryLength:(NSUInteger)length atIndex:(NSUInteger)index];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_render_enc_exec_icb_indirect(aspf_mtl_t enc_h, aspf_mtl_t icb_h, uint64_t indirect_range_gpu_addr) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
        if (enc == nil || icb == nil || indirect_range_gpu_addr == 0u || (indirect_range_gpu_addr & 3u) != 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, executeCommandsInBuffer:indirectBuffer:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @try {
            [enc executeCommandsInBuffer:icb indirectBuffer:(MTLGPUAddress)indirect_range_gpu_addr];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_exec_icb_indirect(aspf_mtl_t enc_h, aspf_mtl_t icb_h, uint64_t indirect_range_gpu_addr) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLIndirectCommandBuffer> icb = (id<MTLIndirectCommandBuffer>)aspf_unwrap(icb_h);
        if (enc == nil || icb == nil || indirect_range_gpu_addr == 0u || (indirect_range_gpu_addr & 3u) != 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, executeCommandsInBuffer:indirectBuffer:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @try {
            [enc executeCommandsInBuffer:icb indirectBuffer:(MTLGPUAddress)indirect_range_gpu_addr];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_compute_enc_dispatch_threads_indirect(aspf_mtl_t enc_h, uint64_t indirect_gpu_addr) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || indirect_gpu_addr == 0u || (indirect_gpu_addr & 3u) != 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, dispatchThreadsWithIndirectBuffer:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @try {
            [enc dispatchThreadsWithIndirectBuffer:(MTLGPUAddress)indirect_gpu_addr];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

// --- MetalFX temporal scaler offsets & scale bounds ---
#if __has_include(<MetalFX/MetalFX.h>)

float aspf_mtl4fx_temporal_min_scale(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) { return 0.0f; }
    if (@available(macOS 14.0, iOS 17.0, *)) {
        Class cls = NSClassFromString(@"MTLFXTemporalScalerDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportedInputContentMinScaleForDevice:)]) {
            return [MTLFXTemporalScalerDescriptor supportedInputContentMinScaleForDevice:dev];
        }
    }
    return 0.0f;
}

float aspf_mtl4fx_temporal_max_scale(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) { return 0.0f; }
    if (@available(macOS 14.0, iOS 17.0, *)) {
        Class cls = NSClassFromString(@"MTLFXTemporalScalerDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportedInputContentMaxScaleForDevice:)]) {
            return [MTLFXTemporalScalerDescriptor supportedInputContentMaxScaleForDevice:dev];
        }
    }
    return 0.0f;
}

int32_t aspf_mtl4fx_temporal_set_offsets(
    aspf_mtl_t scaler_h, const aspf_mtl4fx_temporal_offsets_t *offsets, char *err, uint32_t err_cap
) {
    if (aspf_has_mtl27()) { ASPF_MTL_AVAIL_PUSH
        id<MTL4FXTemporalScaler> s = (id<MTL4FXTemporalScaler>)aspf_unwrap(scaler_h);
        if (s == nil || offsets == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4FXTemporalScaler offset arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(s, setColorContentOffsetX:) ||
            !ASPF_RESPONDS(s, setOutputOffsetX:)) {
            aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler content/output offsets unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            @try {
                s.colorContentOffsetX = (NSUInteger)offsets->color_x;
                s.colorContentOffsetY = (NSUInteger)offsets->color_y;
                s.depthContentOffsetX = (NSUInteger)offsets->depth_x;
                s.depthContentOffsetY = (NSUInteger)offsets->depth_y;
                s.motionContentOffsetX = (NSUInteger)offsets->motion_x;
                s.motionContentOffsetY = (NSUInteger)offsets->motion_y;
                s.reactiveMaskContentOffsetX = (NSUInteger)offsets->reactive_x;
                s.reactiveMaskContentOffsetY = (NSUInteger)offsets->reactive_y;
                s.outputOffsetX = (NSUInteger)offsets->output_x;
                s.outputOffsetY = (NSUInteger)offsets->output_y;
                return ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTL4FXTemporalScaler set offsets");
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4FXTemporalScaler offsets require macOS 27.0 / iOS 27.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

#else

float aspf_mtl4fx_temporal_min_scale(aspf_mtl_t dev) { (void)dev; return 0.0f; }
float aspf_mtl4fx_temporal_max_scale(aspf_mtl_t dev) { (void)dev; return 0.0f; }
int32_t aspf_mtl4fx_temporal_set_offsets(
    aspf_mtl_t scaler, const aspf_mtl4fx_temporal_offsets_t *offsets, char *err, uint32_t err_cap
) {
    (void)scaler; (void)offsets;
    aspf_write_err_cstr(err, err_cap, "MetalFX headers unavailable");
    return ASPF_M4_ERR_UNSUPPORTED;
}

#endif

// --- Placement sparse resources & queue mapping ops ---

static BOOL aspf_sparse_page_size_valid(uint32_t ps) {
    return ps == 101u || ps == 102u || ps == 103u;
}

aspf_mtl_t aspf_mtl_texture_new_sparse(
    aspf_mtl_t dev_h, const aspf_mtl_tex_desc_t *desc,
    uint32_t resource_options, uint32_t placement_sparse_page_size,
    const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || desc == NULL || desc->width == 0u || desc->height == 0u || desc->depth == 0u ||
            !aspf_sparse_page_size_valid(placement_sparse_page_size)) {
            aspf_write_err_cstr(err, err_cap, "invalid placement sparse texture arguments");
            return 0u;
        }
        @autoreleasepool {
            id<MTLTexture> tex = nil;
            @try {
                MTLTextureDescriptor *td = aspf_make_tex_desc(desc);
                if (td == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTLTextureDescriptor allocation failed");
                } else if (![td respondsToSelector:@selector(setPlacementSparsePageSize:)]) {
                    aspf_write_err_cstr(err, err_cap, "placementSparsePageSize unavailable");
                } else {
                    if (resource_options != 0u) {
                        td.resourceOptions = (MTLResourceOptions)(NSUInteger)resource_options;
                    }
                    td.placementSparsePageSize = (MTLSparsePageSize)(NSInteger)placement_sparse_page_size;
                    tex = [dev newTextureWithDescriptor:td];
                    if (tex != nil) {
                        NSString *ns_label = aspf_nsstr_opt(label);
                        if (ns_label != nil) { tex.label = ns_label; }
                    } else {
                        aspf_write_err_cstr(err, err_cap, "newTextureWithDescriptor (sparse) returned nil");
                    }
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newTextureWithDescriptor (sparse)");
                tex = nil;
            }
            return aspf_wrap(tex);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "placement sparse textures require macOS 26.0 / iOS 26.0+");
    return 0u;
}

aspf_mtl_t aspf_mtl_buffer_new_sparse(
    aspf_mtl_t dev_h, uint64_t len, uint32_t resource_options,
    uint32_t placement_sparse_page_size, const char *label, char *err, uint32_t err_cap
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || len == 0u || !aspf_sparse_page_size_valid(placement_sparse_page_size)) {
            aspf_write_err_cstr(err, err_cap, "invalid placement sparse buffer arguments");
            return 0u;
        }
        if (![dev respondsToSelector:@selector(newBufferWithLength:options:placementSparsePageSize:)]) {
            aspf_write_err_cstr(err, err_cap, "newBufferWithLength:options:placementSparsePageSize: unavailable");
            return 0u;
        }
        @autoreleasepool {
            id<MTLBuffer> buf = nil;
            @try {
                buf = [dev newBufferWithLength:(NSUInteger)len
                                       options:(MTLResourceOptions)(NSUInteger)resource_options
                       placementSparsePageSize:(MTLSparsePageSize)(NSInteger)placement_sparse_page_size];
                if (buf != nil) {
                    NSString *ns_label = aspf_nsstr_opt(label);
                    if (ns_label != nil) { buf.label = ns_label; }
                } else {
                    aspf_write_err_cstr(err, err_cap, "newBufferWithLength (sparse) returned nil");
                }
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newBufferWithLength (sparse)");
                buf = nil;
            }
            return aspf_wrap(buf);
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "placement sparse buffers require macOS 26.0 / iOS 26.0+");
    return 0u;
}

int32_t aspf_mtl4_queue_update_texture_mappings(
    aspf_mtl_t q_h, aspf_mtl_t tex_h, aspf_mtl_t heap_opt,
    const aspf_mtl4_sparse_tex_update_t *ops, uint32_t count
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (q == nil || tex == nil || !aspf_handle_opt_valid(heap_opt) || count > (1u << 20) ||
            (count > 0u && ops == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (count == 0u) { return ASPF_M4_ERR_OK; }
        id<MTLHeap> heap = heap_opt != 0u ? (id<MTLHeap>)aspf_unwrap(heap_opt) : nil;
        if (!ASPF_RESPONDS(q, updateTextureMappings:heap:operations:count:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        aspf_queue_drain_async(q);
        MTL4UpdateSparseTextureMappingOperation stack_ops[32];
        MTL4UpdateSparseTextureMappingOperation *buf = count <= 32u
            ? stack_ops
            : (MTL4UpdateSparseTextureMappingOperation *)calloc((size_t)count, sizeof(*buf));
        if (buf == NULL) { return ASPF_M4_ERR_FAILED; }
        for (uint32_t i = 0u; i < count; ++i) {
            if (ops[i].mode > 1u) {
                if (buf != stack_ops) { free(buf); }
                return ASPF_M4_ERR_INVALID_ARG;
            }
            buf[i].mode = (MTLSparseTextureMappingMode)(NSUInteger)ops[i].mode;
            buf[i].textureRegion = MTLRegionMake3D(
                ops[i].x, ops[i].y, ops[i].z, ops[i].w, ops[i].h, ops[i].d);
            buf[i].textureLevel = (NSUInteger)ops[i].level;
            buf[i].textureSlice = (NSUInteger)ops[i].slice;
            buf[i].heapOffset = (NSUInteger)ops[i].heap_offset;
        }
        int32_t rc = ASPF_M4_ERR_OK;
        @try {
            [q updateTextureMappings:tex heap:heap operations:buf count:(NSUInteger)count];
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (buf != stack_ops) { free(buf); }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_queue_copy_texture_mappings(
    aspf_mtl_t q_h, aspf_mtl_t src_tex_h, aspf_mtl_t dst_tex_h,
    const aspf_mtl4_sparse_tex_copy_t *ops, uint32_t count
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLTexture> src = (id<MTLTexture>)aspf_unwrap(src_tex_h);
        id<MTLTexture> dst = (id<MTLTexture>)aspf_unwrap(dst_tex_h);
        if (q == nil || src == nil || dst == nil || count > (1u << 20) ||
            (count > 0u && ops == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (count == 0u) { return ASPF_M4_ERR_OK; }
        if (!ASPF_RESPONDS(q, copyTextureMappingsFromTexture:toTexture:operations:count:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        aspf_queue_drain_async(q);
        MTL4CopySparseTextureMappingOperation stack_ops[32];
        MTL4CopySparseTextureMappingOperation *buf = count <= 32u
            ? stack_ops
            : (MTL4CopySparseTextureMappingOperation *)calloc((size_t)count, sizeof(*buf));
        if (buf == NULL) { return ASPF_M4_ERR_FAILED; }
        for (uint32_t i = 0u; i < count; ++i) {
            buf[i].sourceRegion = MTLRegionMake3D(
                ops[i].src_x, ops[i].src_y, ops[i].src_z, ops[i].src_w, ops[i].src_h, ops[i].src_d);
            buf[i].sourceLevel = (NSUInteger)ops[i].src_level;
            buf[i].sourceSlice = (NSUInteger)ops[i].src_slice;
            buf[i].destinationOrigin = MTLOriginMake(ops[i].dst_x, ops[i].dst_y, ops[i].dst_z);
            buf[i].destinationLevel = (NSUInteger)ops[i].dst_level;
            buf[i].destinationSlice = (NSUInteger)ops[i].dst_slice;
        }
        int32_t rc = ASPF_M4_ERR_OK;
        @try {
            [q copyTextureMappingsFromTexture:src toTexture:dst operations:buf count:(NSUInteger)count];
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (buf != stack_ops) { free(buf); }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_queue_update_buffer_mappings(
    aspf_mtl_t q_h, aspf_mtl_t buf_h, aspf_mtl_t heap_opt,
    const aspf_mtl4_sparse_buf_update_t *ops, uint32_t count
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLBuffer> mbuf = (id<MTLBuffer>)aspf_unwrap(buf_h);
        if (q == nil || mbuf == nil || !aspf_handle_opt_valid(heap_opt) || count > (1u << 20) ||
            (count > 0u && ops == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (count == 0u) { return ASPF_M4_ERR_OK; }
        id<MTLHeap> heap = heap_opt != 0u ? (id<MTLHeap>)aspf_unwrap(heap_opt) : nil;
        if (!ASPF_RESPONDS(q, updateBufferMappings:heap:operations:count:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        aspf_queue_drain_async(q);
        MTL4UpdateSparseBufferMappingOperation stack_ops[32];
        MTL4UpdateSparseBufferMappingOperation *buf = count <= 32u
            ? stack_ops
            : (MTL4UpdateSparseBufferMappingOperation *)calloc((size_t)count, sizeof(*buf));
        if (buf == NULL) { return ASPF_M4_ERR_FAILED; }
        for (uint32_t i = 0u; i < count; ++i) {
            if (ops[i].mode > 1u) {
                if (buf != stack_ops) { free(buf); }
                return ASPF_M4_ERR_INVALID_ARG;
            }
            buf[i].mode = (MTLSparseTextureMappingMode)(NSUInteger)ops[i].mode;
            buf[i].bufferRange = NSMakeRange((NSUInteger)ops[i].range_loc, (NSUInteger)ops[i].range_len);
            buf[i].heapOffset = (NSUInteger)ops[i].heap_offset;
        }
        int32_t rc = ASPF_M4_ERR_OK;
        @try {
            [q updateBufferMappings:mbuf heap:heap operations:buf count:(NSUInteger)count];
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (buf != stack_ops) { free(buf); }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_queue_copy_buffer_mappings(
    aspf_mtl_t q_h, aspf_mtl_t src_buf_h, aspf_mtl_t dst_buf_h,
    const aspf_mtl4_sparse_buf_copy_t *ops, uint32_t count
) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLBuffer> src = (id<MTLBuffer>)aspf_unwrap(src_buf_h);
        id<MTLBuffer> dst = (id<MTLBuffer>)aspf_unwrap(dst_buf_h);
        if (q == nil || src == nil || dst == nil || count > (1u << 20) ||
            (count > 0u && ops == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (count == 0u) { return ASPF_M4_ERR_OK; }
        if (!ASPF_RESPONDS(q, copyBufferMappingsFromBuffer:toBuffer:operations:count:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        aspf_queue_drain_async(q);
        MTL4CopySparseBufferMappingOperation stack_ops[32];
        MTL4CopySparseBufferMappingOperation *buf = count <= 32u
            ? stack_ops
            : (MTL4CopySparseBufferMappingOperation *)calloc((size_t)count, sizeof(*buf));
        if (buf == NULL) { return ASPF_M4_ERR_FAILED; }
        for (uint32_t i = 0u; i < count; ++i) {
            buf[i].sourceRange = NSMakeRange((NSUInteger)ops[i].src_loc, (NSUInteger)ops[i].src_len);
            buf[i].destinationOffset = (NSUInteger)ops[i].dst_offset;
        }
        int32_t rc = ASPF_M4_ERR_OK;
        @try {
            [q copyBufferMappingsFromBuffer:src toBuffer:dst operations:buf count:(NSUInteger)count];
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_M4_ERR_FAILED;
        }
        if (buf != stack_ops) { free(buf); }
        return rc;
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

// ---------------------------------------------------------------------------
// v5 Additive Surface — MTLTensor & MTL4MachineLearning (macOS/iOS 26.0+)
// ---------------------------------------------------------------------------

_Static_assert(ASPF_MTL_TENSOR_MAX_RANK == MTL_TENSOR_MAX_RANK, "MTL_TENSOR_MAX_RANK mismatch");
_Static_assert(sizeof(aspf_mtl_tensor_desc_t) == 16, "aspf_mtl_tensor_desc_t size mismatch");
_Static_assert(sizeof(aspf_mtl_tensor_info_t) == 32, "aspf_mtl_tensor_info_t size mismatch");
_Static_assert(sizeof(aspf_mtl_tensor_scales_attach_t) == 32, "aspf_mtl_tensor_scales_attach_t size mismatch");
_Static_assert(sizeof(aspf_mtl4_ml_input_dims_t) == 16, "aspf_mtl4_ml_input_dims_t size mismatch");
_Static_assert(sizeof(aspf_mtl4_ml_binding_info_t) == 32, "aspf_mtl4_ml_binding_info_t size mismatch");

int32_t aspf_mtl4_has_os264_support(void) {
    return aspf_has_mtl264() ? 1 : 0;
}

int32_t aspf_mtl4_has_os27_support(void) {
    return aspf_has_mtl27() ? 1 : 0;
}

int32_t aspf_mtl_device_supports_tensor(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @try {
            if ([dev supportsFamily:MTLGPUFamilyMetal4] &&
                NSClassFromString(@"MTLTensorDescriptor") != Nil &&
                NSClassFromString(@"MTLTensorExtents") != Nil &&
                ASPF_RESPONDS(dev, newTensorWithDescriptor:error:) &&
                ASPF_RESPONDS(dev, tensorSizeAndAlignWithDescriptor:)) {
                return 1;
            }
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

int32_t aspf_mtl_device_supports_ml_encoder(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        @try {
            if ([dev supportsFamily:MTLGPUFamilyMetal4] &&
                NSClassFromString(@"MTL4MachineLearningPipelineDescriptor") != Nil &&
                ASPF_RESPONDS(dev, newCommandBuffer) &&
                ASPF_RESPONDS(dev, newCompilerWithDescriptor:error:)) {
                return 1;
            }
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    ASPF_MTL_AVAIL_POP }
    return 0;
}

int32_t aspf_mtl_library_has_function(aspf_mtl_t lib_h, const char *name) {
    id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
    if (lib == nil || !aspf_cstr_nonempty(name)) {
        return 0;
    }
    @autoreleasepool {
        @try {
            NSString *ns_name = [NSString stringWithUTF8String:name];
            if (ns_name == nil) {
                return 0;
            }
            NSArray<NSString *> *names = [lib functionNames];
            return (names != nil && [names containsObject:ns_name]) ? 1 : 0;
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    }
}

static int32_t aspf_tensor_validate_dtype(
    uint32_t dtype, BOOL allow_scale_only,
    uint32_t *out_bits, BOOL *out_is_sub8_or_fp8,
    char *err, uint32_t err_cap
) {
    uint32_t bits = 0u;
    BOOL sub8_or_fp8 = NO;
    switch (dtype) {
        case 3u:   // Float32
        case 29u:  // Int32
        case 33u:  // UInt32
            bits = 32u;
            break;
        case 16u:  // Float16
        case 37u:  // Int16
        case 41u:  // UInt16
        case 121u: // BFloat16
            bits = 16u;
            break;
        case 45u:  // Int8
        case 49u:  // UInt8
            bits = 8u;
            break;
        case 143u: // Int4 (26.4+)
        case 144u: // UInt4 (26.4+)
            if (!aspf_has_mtl264()) {
                aspf_write_err_cstr(err, err_cap, "Int4/UInt4 tensor data types require macOS 26.4 / iOS 26.4+");
                return ASPF_M4_ERR_UNSUPPORTED;
            }
            bits = 4u;
            sub8_or_fp8 = YES;
            break;
        case 145u: // MetalFloat8UE8M0 (27.0+, scales plane only)
            if (!aspf_has_mtl27()) {
                aspf_write_err_cstr(err, err_cap, "FP8 tensor data types require macOS 27.0 / iOS 27.0+");
                return ASPF_M4_ERR_UNSUPPORTED;
            }
            if (!allow_scale_only) {
                aspf_write_err_cstr(err, err_cap, "MetalFloat8UE8M0 is only valid on a Scales auxiliary plane");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            bits = 8u;
            sub8_or_fp8 = YES;
            break;
        case 141u: // MetalFloat8E5M2 (27.0+)
        case 142u: // MetalFloat8E4M3 (27.0+)
            if (!aspf_has_mtl27()) {
                aspf_write_err_cstr(err, err_cap, "FP8 tensor data types require macOS 27.0 / iOS 27.0+");
                return ASPF_M4_ERR_UNSUPPORTED;
            }
            bits = 8u;
            sub8_or_fp8 = YES;
            break;
        case 148u: // MetalFloat4E2M1 (27.0+)
            if (!aspf_has_mtl27()) {
                aspf_write_err_cstr(err, err_cap, "FP4 tensor data types require macOS 27.0 / iOS 27.0+");
                return ASPF_M4_ERR_UNSUPPORTED;
            }
            bits = 4u;
            sub8_or_fp8 = YES;
            break;
        case 149u: // UInt2 (27.0+)
        case 150u: // Int2 (27.0+)
            if (!aspf_has_mtl27()) {
                aspf_write_err_cstr(err, err_cap, "Int2/UInt2 tensor data types require macOS 27.0 / iOS 27.0+");
                return ASPF_M4_ERR_UNSUPPORTED;
            }
            bits = 2u;
            sub8_or_fp8 = YES;
            break;
        default:
            aspf_write_err_cstr(err, err_cap, "invalid MTLTensorDataType");
            return ASPF_M4_ERR_INVALID_ARG;
    }
    if (out_bits != NULL) { *out_bits = bits; }
    if (out_is_sub8_or_fp8 != NULL) { *out_is_sub8_or_fp8 = sub8_or_fp8; }
    return ASPF_M4_ERR_OK;
}

static uint32_t aspf_tensor_dtype_bits(uint32_t dtype) {
    uint32_t bits = 0u;
    if (aspf_tensor_validate_dtype(dtype, YES, &bits, NULL, NULL, 0u) == ASPF_M4_ERR_OK) {
        return bits;
    }
    return 0u;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static int32_t aspf_tensor_error_rc(NSError *ns_err) {
    if (ns_err != nil &&
        ns_err.domain != nil &&
        [ns_err.domain isEqualToString:@"MTLTensorDomain"] &&
        ns_err.code == (NSInteger)MTLTensorErrorInvalidDescriptor) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    return ASPF_M4_ERR_FAILED;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static MTLTensorExtents *aspf_make_tensor_extents(const int64_t *vals, uint32_t rank) {
    if (rank > ASPF_MTL_TENSOR_MAX_RANK || (rank > 0u && vals == NULL)) {
        return nil;
    }
    if (rank == 0u) {
        return [[MTLTensorExtents alloc] initWithRank:0u values:NULL];
    }
    NSInteger tmp[ASPF_MTL_TENSOR_MAX_RANK];
    for (uint32_t i = 0u; i < rank; ++i) {
        tmp[i] = (NSInteger)vals[i];
    }
    return [[MTLTensorExtents alloc] initWithRank:(NSUInteger)rank values:tmp];
}

API_AVAILABLE(macos(26.0), ios(26.0))
static int32_t aspf_make_compact_tensor_strides(
    const int64_t *dims, uint32_t rank, uint32_t bits, BOOL sub8_or_fp8, uint32_t usage,
    int64_t out_strides[ASPF_MTL_TENSOR_MAX_RANK], char *err, uint32_t err_cap
) {
    if (rank == 0u) {
        return ASPF_M4_ERR_OK;
    }
    out_strides[0] = 1;
    uint64_t align_sub8 = sub8_or_fp8 ? (uint64_t)(1024u / bits) : 1u;
    uint64_t align_ml1 = (!sub8_or_fp8 && (usage & 0x4u) != 0u && bits > 0u) ? (uint64_t)(512u / bits) : 1u;
    if (align_sub8 == 0u) { align_sub8 = 1u; }
    if (align_ml1 == 0u) { align_ml1 = 1u; }
    for (uint32_t i = 1u; i < rank; ++i) {
        uint64_t prod = 0u;
        if (__builtin_mul_overflow((uint64_t)out_strides[i - 1u], (uint64_t)dims[i - 1u], &prod)) {
            aspf_write_err_cstr(err, err_cap, "tensor compact stride overflow");
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        uint64_t align = sub8_or_fp8 ? align_sub8 : (i == 1u ? align_ml1 : 1u);
        if (align > 1u) {
            uint64_t rem = prod % align;
            if (rem != 0u) {
                if (__builtin_add_overflow(prod, align - rem, &prod)) {
                    aspf_write_err_cstr(err, err_cap, "tensor aligned stride overflow");
                    return ASPF_M4_ERR_OUT_OF_BOUNDS;
                }
            }
        }
        if (prod > (uint64_t)INT64_MAX) {
            aspf_write_err_cstr(err, err_cap, "tensor compact stride exceeds INT64_MAX");
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        out_strides[i] = (int64_t)prod;
    }
    return ASPF_M4_ERR_OK;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static int32_t aspf_build_tensor_desc(
    const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    BOOL allow_strides,
    BOOL synthesize_strides,
    MTLTensorDescriptor **out_td,
    uint32_t *out_bits,
    BOOL *out_is_sub8_or_fp8,
    char *err, uint32_t err_cap
) {
    *out_td = nil;
    if (desc == NULL || desc->_pad != 0u) {
        aspf_write_err_cstr(err, err_cap, "null or invalid MTLTensorDescriptor (reserved _pad must be 0)");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    uint32_t bits = 0u;
    BOOL sub8_or_fp8 = NO;
    int32_t drc = aspf_tensor_validate_dtype(desc->data_type, NO, &bits, &sub8_or_fp8, err, err_cap);
    if (drc != ASPF_M4_ERR_OK) {
        return drc;
    }
    if (desc->usage == 0u || (desc->usage & ~0x7u) != 0u) {
        aspf_write_err_cstr(err, err_cap, "invalid MTLTensorUsage (must be non-zero subset of Compute|Render|MachineLearning)");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (aspf_options_storage_mode(desc->resource_options) == MTLStorageModeMemoryless) {
        aspf_write_err_cstr(err, err_cap, "MTLTensor does not support memoryless storage");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (rank > ASPF_MTL_TENSOR_MAX_RANK || (rank > 0u && dims == NULL)) {
        aspf_write_err_cstr(err, err_cap, "invalid tensor rank (expected 0..=16) or null dims");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    for (uint32_t i = 0u; i < rank; ++i) {
        if (dims[i] <= 0) {
            aspf_write_err_cstr(err, err_cap, "all tensor dimensions must be > 0");
            return ASPF_M4_ERR_INVALID_ARG;
        }
    }
    if (sub8_or_fp8 && (rank == 0u || (dims[0] % 32) != 0)) {
        aspf_write_err_cstr(err, err_cap, "sub-byte/FP8 tensor requires rank >= 1 and dims[0] multiple of 32");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    BOOL has_strides = (strides_opt != NULL) || (strides_rank > 0u);
    if (has_strides) {
        if (!allow_strides) {
            aspf_write_err_cstr(err, err_cap, "tensor strides are only valid for buffer-backed tensors");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (strides_rank != rank || (strides_rank > 0u && strides_opt == NULL)) {
            aspf_write_err_cstr(err, err_cap, "tensor strides rank must match dims rank");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        for (uint32_t i = 0u; i < rank; ++i) {
            if (strides_opt[i] <= 0) {
                aspf_write_err_cstr(err, err_cap, "all tensor strides must be > 0");
                return ASPF_M4_ERR_INVALID_ARG;
            }
        }
        if (rank > 0u && strides_opt[0] != 1) {
            aspf_write_err_cstr(err, err_cap, "tensor descriptor strides[0] must be 1");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (sub8_or_fp8 && rank > 1u) {
            for (uint32_t i = 1u; i < rank; ++i) {
                uint64_t sbits = 0u;
                if (__builtin_mul_overflow((uint64_t)strides_opt[i], (uint64_t)bits, &sbits) ||
                    (sbits % (128u * 8u)) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "sub-byte/FP8 tensor strides[i] (i >= 1) must be a multiple of 128 bytes");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
        }
        if ((desc->usage & 0x4u) != 0u && rank > 1u) {
            uint64_t s1_bits = 0u;
            if (__builtin_mul_overflow((uint64_t)strides_opt[1], (uint64_t)bits, &s1_bits) ||
                (s1_bits % (64u * 8u)) != 0u) {
                aspf_write_err_cstr(err, err_cap, "MachineLearning tensor strides[1] must be a multiple of 64 bytes");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            for (uint32_t i = 2u; i < rank; ++i) {
                uint64_t expected = 0u;
                if (__builtin_mul_overflow((uint64_t)strides_opt[i - 1u], (uint64_t)dims[i - 1u], &expected) ||
                    (uint64_t)strides_opt[i] != expected) {
                    aspf_write_err_cstr(err, err_cap, "MachineLearning tensor strides[i] (i >= 2) must equal strides[i-1] * dims[i-1]");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
        }
    }
    MTLTensorExtents *dim_ext = aspf_make_tensor_extents(dims, rank);
    if (dim_ext == nil) {
        aspf_write_err_cstr(err, err_cap, "MTLTensorExtents allocation failed");
        return ASPF_M4_ERR_FAILED;
    }
    MTLTensorExtents *stride_ext = nil;
    if (has_strides) {
        stride_ext = aspf_make_tensor_extents(strides_opt, strides_rank);
        if (stride_ext == nil) {
            aspf_write_err_cstr(err, err_cap, "MTLTensorExtents (strides) allocation failed");
            return ASPF_M4_ERR_FAILED;
        }
    } else if (synthesize_strides) {
        int64_t compact[ASPF_MTL_TENSOR_MAX_RANK];
        int32_t src = aspf_make_compact_tensor_strides(
            dims, rank, bits, sub8_or_fp8, desc->usage, compact, err, err_cap);
        if (src != ASPF_M4_ERR_OK) {
            return src;
        }
        stride_ext = aspf_make_tensor_extents(rank > 0u ? compact : NULL, rank);
        if (stride_ext == nil) {
            aspf_write_err_cstr(err, err_cap, "MTLTensorExtents (compact strides) allocation failed");
            return ASPF_M4_ERR_FAILED;
        }
    }
    MTLTensorDescriptor *td = [MTLTensorDescriptor new];
    if (td == nil) {
        aspf_write_err_cstr(err, err_cap, "MTLTensorDescriptor allocation failed");
        return ASPF_M4_ERR_FAILED;
    }
    td.dimensions = dim_ext;
    td.strides = stride_ext;
    td.dataType = (MTLTensorDataType)(NSInteger)desc->data_type;
    td.usage = (MTLTensorUsage)(NSUInteger)desc->usage;
    td.resourceOptions = (MTLResourceOptions)(NSUInteger)desc->resource_options;
    *out_td = td;
    if (out_bits != NULL) { *out_bits = bits; }
    if (out_is_sub8_or_fp8 != NULL) { *out_is_sub8_or_fp8 = sub8_or_fp8; }
    return ASPF_M4_ERR_OK;
}

API_AVAILABLE(macos(26.0), ios(26.0))
static int32_t aspf_tensor_plane_shape(
    id<MTLTensor> t, uint32_t plane,
    uint32_t *out_rank, uint64_t out_dims[ASPF_MTL_TENSOR_MAX_RANK], uint32_t *out_bits
) {
    MTLTensorExtents *dims = t.dimensions;
    if (dims == nil || dims.rank > ASPF_MTL_TENSOR_MAX_RANK) {
        return ASPF_M4_ERR_FAILED;
    }
    uint32_t rank = (uint32_t)dims.rank;
    if (plane == 0u) {
        uint32_t bits = aspf_tensor_dtype_bits((uint32_t)t.dataType);
        if (bits == 0u) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        for (uint32_t i = 0u; i < rank; ++i) {
            NSInteger d = [dims extentAtDimensionIndex:i];
            if (d <= 0) { return ASPF_M4_ERR_FAILED; }
            out_dims[i] = (uint64_t)d;
        }
        *out_rank = rank;
        *out_bits = bits;
        return ASPF_M4_ERR_OK;
    }
    if (plane == 1u) {
        if (!aspf_has_mtl27()) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        ASPF_MTL_AVAIL_PUSH
        if (!ASPF_RESPONDS(t, auxiliaryPlanes)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        NSArray<id<MTLTensorAuxiliaryPlane>> *planes = t.auxiliaryPlanes;
        id<MTLTensorAuxiliaryPlane> found = nil;
        for (id<MTLTensorAuxiliaryPlane> p in planes) {
            if (p.planeType == MTLTensorPlaneTypeScales) {
                found = p;
                break;
            }
        }
        if (found == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        uint32_t bits = aspf_tensor_dtype_bits((uint32_t)found.dataType);
        MTLTensorExtents *bf = found.blockFactors;
        if (bits == 0u || bf == nil || bf.rank != rank) {
            return ASPF_M4_ERR_FAILED;
        }
        for (uint32_t i = 0u; i < rank; ++i) {
            NSInteger d = [dims extentAtDimensionIndex:i];
            NSInteger f = [bf extentAtDimensionIndex:i];
            if (d <= 0 || f <= 0 || (d % f) != 0) { return ASPF_M4_ERR_FAILED; }
            out_dims[i] = (uint64_t)(d / f);
        }
        *out_rank = rank;
        *out_bits = bits;
        return ASPF_M4_ERR_OK;
        ASPF_MTL_AVAIL_POP
    }
    return ASPF_M4_ERR_INVALID_ARG;
}

static int32_t aspf_tensor_validate_slice(
    const uint64_t plane_dims[ASPF_MTL_TENSOR_MAX_RANK], uint32_t plane_rank, uint32_t plane_bits,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank,
    uint64_t *out_total_elems
) {
    if (rank != plane_rank || rank > ASPF_MTL_TENSOR_MAX_RANK) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (rank > 0u && (origin == NULL || slice_dims == NULL)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    uint64_t total = 1u;
    for (uint32_t i = 0u; i < rank; ++i) {
        if (origin[i] < 0 || slice_dims[i] <= 0) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        uint64_t o = (uint64_t)origin[i];
        uint64_t s = (uint64_t)slice_dims[i];
        if (o > plane_dims[i] || s > plane_dims[i] - o) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
        if (__builtin_mul_overflow(total, s, &total)) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
    }
    if (rank > 0u && plane_bits < 8u) {
        int64_t epb = (int64_t)(8u / plane_bits);
        if ((origin[0] % epb) != 0 || (slice_dims[0] % epb) != 0) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
    }
    if (out_total_elems != NULL) { *out_total_elems = total; }
    return ASPF_M4_ERR_OK;
}

static int32_t aspf_tensor_validate_cpu_strides(
    const int64_t *slice_dims, const int64_t *strides, uint32_t rank,
    uint32_t plane_bits, uint64_t buf_len
) {
    if (rank > 0u && (slice_dims == NULL || strides == NULL)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    uint64_t max_elem_idx = 0u;
    for (uint32_t i = 0u; i < rank; ++i) {
        if (strides[i] <= 0) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (i == 0u && plane_bits < 8u && strides[0] != 1) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (i > 0u) {
            uint64_t min_stride = 0u;
            if (__builtin_mul_overflow((uint64_t)strides[i - 1u], (uint64_t)slice_dims[i - 1u], &min_stride) ||
                (uint64_t)strides[i] < min_stride) {
                return ASPF_M4_ERR_INVALID_ARG;
            }
            if (plane_bits < 8u) {
                int64_t epb = (int64_t)(8u / plane_bits);
                if ((strides[i] % epb) != 0) {
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
        }
        uint64_t span = 0u;
        if (__builtin_mul_overflow((uint64_t)(slice_dims[i] - 1), (uint64_t)strides[i], &span) ||
            __builtin_add_overflow(max_elem_idx, span, &max_elem_idx)) {
            return ASPF_M4_ERR_OUT_OF_BOUNDS;
        }
    }
    uint64_t spanned_elems = 0u;
    uint64_t spanned_bits = 0u;
    if (__builtin_add_overflow(max_elem_idx, 1u, &spanned_elems) ||
        __builtin_mul_overflow(spanned_elems, (uint64_t)plane_bits, &spanned_bits)) {
        return ASPF_M4_ERR_OUT_OF_BOUNDS;
    }
    uint64_t needed_bytes = (spanned_bits / 8u) + ((spanned_bits % 8u) != 0u ? 1u : 0u);
    if (buf_len < needed_bytes) {
        return ASPF_M4_ERR_OUT_OF_BOUNDS;
    }
    return ASPF_M4_ERR_OK;
}

int32_t aspf_mtl_device_tensor_size_align(
    aspf_mtl_t dev_h, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    aspf_mtl_size_align_t *out, char *err, uint32_t err_cap
) {
    if (out != NULL) {
        out->size = 0u;
        out->align = 0u;
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || out == NULL) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice or output SizeAndAlign");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(dev, tensorSizeAndAlignWithDescriptor:)) {
            aspf_write_err_cstr(err, err_cap, "tensorSizeAndAlignWithDescriptor: unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            @try {
                MTLTensorDescriptor *td = nil;
                int32_t rc = aspf_build_tensor_desc(
                    desc, dims, rank, strides_opt, strides_rank, YES, YES, &td, NULL, NULL, err, err_cap);
                if (rc != ASPF_M4_ERR_OK) {
                    return rc;
                }
                MTLSizeAndAlign sa = [dev tensorSizeAndAlignWithDescriptor:td];
                out->size = (uint64_t)sa.size;
                out->align = (uint64_t)sa.align;
                return ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "tensorSizeAndAlignWithDescriptor:");
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTLTensor requires macOS 26.0 / iOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_tensor_new(
    aspf_mtl_t dev_h, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const char *label, aspf_mtl_t *out_tensor, char *err, uint32_t err_cap
) {
    if (out_tensor != NULL) { *out_tensor = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil || out_tensor == NULL) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice or out_tensor");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(dev, newTensorWithDescriptor:error:)) {
            aspf_write_err_cstr(err, err_cap, "newTensorWithDescriptor:error: unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            @try {
                MTLTensorDescriptor *td = nil;
                int32_t rc = aspf_build_tensor_desc(
                    desc, dims, rank, NULL, 0u, NO, NO, &td, NULL, NULL, err, err_cap);
                if (rc != ASPF_M4_ERR_OK) {
                    return rc;
                }
                NSError *ns_err = nil;
                id<MTLTensor> t = [dev newTensorWithDescriptor:td error:&ns_err];
                if (t == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newTensorWithDescriptor:error: returned nil");
                    return aspf_tensor_error_rc(ns_err);
                }
                NSString *ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) { t.label = ns_label; }
                *out_tensor = aspf_wrap(t);
                return *out_tensor != 0u ? ASPF_M4_ERR_OK : ASPF_M4_ERR_FAILED;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newTensorWithDescriptor:error:");
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTLTensor requires macOS 26.0 / iOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_buffer_new_tensor(
    aspf_mtl_t buf_h, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    uint64_t offset, const char *label,
    aspf_mtl_t *out_tensor, char *err, uint32_t err_cap
) {
    if (out_tensor != NULL) { *out_tensor = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
        if (buf == nil || out_tensor == NULL || desc == NULL) {
            aspf_write_err_cstr(err, err_cap, "null MTLBuffer, desc, or out_tensor");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((desc->usage & 0x4u) != 0u && offset != 0u) {
            aspf_write_err_cstr(err, err_cap, "buffer tensor offset must be 0 when usage includes MachineLearning");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(buf, newTensorWithDescriptor:offset:error:)) {
            aspf_write_err_cstr(err, err_cap, "MTLBuffer newTensorWithDescriptor:offset:error: unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            @try {
                MTLTensorDescriptor *td = nil;
                uint32_t bits = 0u;
                BOOL sub8_or_fp8 = NO;
                int32_t rc = aspf_build_tensor_desc(
                    desc, dims, rank, strides_opt, strides_rank, YES, YES, &td, &bits, &sub8_or_fp8, err, err_cap);
                if (rc != ASPF_M4_ERR_OK) {
                    return rc;
                }
                uint64_t req_align = sub8_or_fp8 ? 128u : (uint64_t)(bits / 8u);
                if (req_align > 0u && (offset % req_align) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "buffer tensor offset is misaligned for data type");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
                uint64_t buf_len = (uint64_t)buf.length;
                id<MTLDevice> dev = buf.device;
                if (dev != nil && ASPF_RESPONDS(dev, tensorSizeAndAlignWithDescriptor:)) {
                    MTLSizeAndAlign sa = [dev tensorSizeAndAlignWithDescriptor:td];
                    if (offset > buf_len || (uint64_t)sa.size > buf_len - offset) {
                        aspf_write_err_cstr(err, err_cap, "buffer is too small for tensor at offset");
                        return ASPF_M4_ERR_OUT_OF_BOUNDS;
                    }
                } else if (offset > buf_len) {
                    aspf_write_err_cstr(err, err_cap, "buffer tensor offset exceeds buffer length");
                    return ASPF_M4_ERR_OUT_OF_BOUNDS;
                }
                NSError *ns_err = nil;
                id<MTLTensor> t = [buf newTensorWithDescriptor:td offset:(NSUInteger)offset error:&ns_err];
                if (t == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "MTLBuffer newTensorWithDescriptor:offset:error: returned nil");
                    return aspf_tensor_error_rc(ns_err);
                }
                NSString *ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) { t.label = ns_label; }
                *out_tensor = aspf_wrap(t);
                return *out_tensor != 0u ? ASPF_M4_ERR_OK : ASPF_M4_ERR_FAILED;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTLBuffer newTensorWithDescriptor:offset:error:");
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTLTensor requires macOS 26.0 / iOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_tensor_new_with_scales(
    aspf_mtl_t dev_h, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    uint32_t scales_data_type,
    const int64_t *block_factors_opt, uint32_t block_factors_rank,
    const aspf_mtl_tensor_scales_attach_t *attachments_opt,
    const char *label, aspf_mtl_t *out_tensor, char *err, uint32_t err_cap
) {
    if (out_tensor != NULL) { *out_tensor = 0u; }
    if (!aspf_has_mtl27()) {
        aspf_write_err_cstr(err, err_cap, "MTLTensor auxiliary planes require macOS 27.0 / iOS 27.0+");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    ASPF_MTL_AVAIL_PUSH
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || out_tensor == NULL || desc == NULL) {
        aspf_write_err_cstr(err, err_cap, "null MTLDevice, desc, or out_tensor");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (rank == 0u) {
        aspf_write_err_cstr(err, err_cap, "multi-plane tensor does not support rank 0");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if ((desc->usage & 0x4u) != 0u) {
        aspf_write_err_cstr(err, err_cap, "multi-plane tensor does not support MachineLearning usage");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (scales_data_type != 145u) {
        aspf_write_err_cstr(err, err_cap, "Scales auxiliary plane requires MetalFloat8UE8M0 (145)");
        return ASPF_M4_ERR_INVALID_ARG;
    }
    if (NSClassFromString(@"MTLTensorAuxiliaryPlaneDescriptor") == Nil ||
        NSClassFromString(@"MTLTensorAuxiliaryPlaneDescriptorMap") == Nil) {
        aspf_write_err_cstr(err, err_cap, "MTLTensorAuxiliaryPlaneDescriptor classes unavailable");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    BOOL has_att = (attachments_opt != NULL);
    id<MTLBuffer> data_buf = nil;
    id<MTLBuffer> scales_buf = nil;
    if (has_att) {
        data_buf = (id<MTLBuffer>)aspf_unwrap(attachments_opt->data_buf);
        scales_buf = (id<MTLBuffer>)aspf_unwrap(attachments_opt->scales_buf);
        if (data_buf == nil || scales_buf == nil) {
            aspf_write_err_cstr(err, err_cap, "multi-plane tensor attachments require both valid data_buf and scales_buf");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if ((attachments_opt->scales_offset % 128u) != 0u) {
            aspf_write_err_cstr(err, err_cap, "Scales auxiliary plane buffer offset must be 128-byte aligned");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (NSClassFromString(@"MTLTensorBufferAttachments") == Nil ||
            !ASPF_RESPONDS(dev, newTensorWithDescriptor:attachments:error:)) {
            aspf_write_err_cstr(err, err_cap, "newTensorWithDescriptor:attachments:error: unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
    } else if (!ASPF_RESPONDS(dev, newTensorWithDescriptor:error:)) {
        aspf_write_err_cstr(err, err_cap, "newTensorWithDescriptor:error: unavailable");
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    @autoreleasepool {
        @try {
            MTLTensorDescriptor *td = nil;
            uint32_t bits = 0u;
            BOOL sub8_or_fp8 = NO;
            int32_t rc = aspf_build_tensor_desc(
                desc, dims, rank, strides_opt, strides_rank, has_att, has_att, &td, &bits, &sub8_or_fp8, err, err_cap);
            if (rc != ASPF_M4_ERR_OK) {
                return rc;
            }
            if (bits > 8u) {
                aspf_write_err_cstr(err, err_cap, "multi-plane tensor requires data plane type <= 1 byte");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            int64_t default_bf[ASPF_MTL_TENSOR_MAX_RANK];
            const int64_t *bf_vals = block_factors_opt;
            if (block_factors_opt == NULL && block_factors_rank == 0u) {
                default_bf[0] = 32;
                for (uint32_t i = 1u; i < rank; ++i) { default_bf[i] = 1; }
                bf_vals = default_bf;
            } else if (block_factors_rank != rank || block_factors_opt == NULL) {
                aspf_write_err_cstr(err, err_cap, "block_factors rank must match tensor rank");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            if (bf_vals[0] != 32) {
                aspf_write_err_cstr(err, err_cap, "Scales block_factors[0] must be 32");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            for (uint32_t i = 1u; i < rank; ++i) {
                if (bf_vals[i] != 1) {
                    aspf_write_err_cstr(err, err_cap, "Scales block_factors[i] (i >= 1) must be 1");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
            for (uint32_t i = 0u; i < rank; ++i) {
                if ((dims[i] % bf_vals[i]) != 0) {
                    aspf_write_err_cstr(err, err_cap, "tensor dims must be divisible by block_factors");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
            if (has_att) {
                uint64_t data_align = sub8_or_fp8 ? 128u : (uint64_t)(bits / 8u);
                if (data_align > 0u && (attachments_opt->data_offset % data_align) != 0u) {
                    aspf_write_err_cstr(err, err_cap, "data plane buffer offset is misaligned for data type");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
                if (attachments_opt->data_offset >= (uint64_t)data_buf.length ||
                    attachments_opt->scales_offset >= (uint64_t)scales_buf.length) {
                    aspf_write_err_cstr(err, err_cap, "plane attachment buffer offset out of bounds");
                    return ASPF_M4_ERR_OUT_OF_BOUNDS;
                }
            }
            MTLTensorExtents *bf_ext = aspf_make_tensor_extents(bf_vals, rank);
            MTLTensorAuxiliaryPlaneDescriptor *aux = [MTLTensorAuxiliaryPlaneDescriptor new];
            MTLTensorAuxiliaryPlaneDescriptorMap *map = [MTLTensorAuxiliaryPlaneDescriptorMap new];
            if (bf_ext == nil || aux == nil || map == nil) {
                aspf_write_err_cstr(err, err_cap, "MTLTensorAuxiliaryPlaneDescriptor allocation failed");
                return ASPF_M4_ERR_FAILED;
            }
            aux.dataType = MTLTensorDataTypeMetalFloat8UE8M0;
            aux.blockFactors = bf_ext;
            [map setDescriptor:aux forPlane:MTLTensorPlaneTypeScales];
            td.auxiliaryPlanes = map;

            NSError *ns_err = nil;
            id<MTLTensor> t = nil;
            if (has_att) {
                MTLTensorBufferAttachments *att = [MTLTensorBufferAttachments new];
                if (att == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTLTensorBufferAttachments allocation failed");
                    return ASPF_M4_ERR_FAILED;
                }
                [att setBuffer:data_buf offset:(NSUInteger)attachments_opt->data_offset forPlane:MTLTensorPlaneTypeData];
                [att setBuffer:scales_buf offset:(NSUInteger)attachments_opt->scales_offset forPlane:MTLTensorPlaneTypeScales];
                t = [dev newTensorWithDescriptor:td attachments:att error:&ns_err];
            } else {
                t = [dev newTensorWithDescriptor:td error:&ns_err];
            }
            if (t == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "multi-plane newTensorWithDescriptor failed");
                return aspf_tensor_error_rc(ns_err);
            }
            NSString *ns_label = aspf_nsstr_opt(label);
            if (ns_label != nil) { t.label = ns_label; }
            *out_tensor = aspf_wrap(t);
            return *out_tensor != 0u ? ASPF_M4_ERR_OK : ASPF_M4_ERR_FAILED;
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "aspf_mtl_tensor_new_with_scales");
            return ASPF_M4_ERR_FAILED;
        }
    }
    ASPF_MTL_AVAIL_POP
}

uint64_t aspf_mtl_tensor_gpu_resource_id(aspf_mtl_t tensor_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTensor> t = (id<MTLTensor>)aspf_unwrap(tensor_h);
        if (t == nil || !ASPF_RESPONDS(t, gpuResourceID)) {
            return 0u;
        }
        @try {
            return [t gpuResourceID]._impl;
        } @catch (NSException *ex) {
            (void)ex;
            return 0u;
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

int32_t aspf_mtl_tensor_get_info(aspf_mtl_t tensor_h, aspf_mtl_tensor_info_t *out) {
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTensor> t = (id<MTLTensor>)aspf_unwrap(tensor_h);
        if (t == nil || out == NULL) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        @autoreleasepool {
            @try {
                MTLTensorExtents *dims = t.dimensions;
                out->rank = dims != nil ? (uint32_t)dims.rank : 0u;
                out->data_type = (uint32_t)t.dataType;
                out->usage = (uint32_t)t.usage;
                out->storage_mode = (uint32_t)t.storageMode;
                out->resource_options = (uint32_t)t.resourceOptions;
                out->buffer_offset = (uint64_t)t.bufferOffset;
                uint32_t flags = 0u;
                if (t.buffer != nil) { flags |= ASPF_MTL_TENSOR_INFO_HAS_BUFFER; }
                if (t.strides != nil) { flags |= ASPF_MTL_TENSOR_INFO_HAS_STRIDES; }
                if (aspf_has_mtl27() && ASPF_RESPONDS(t, auxiliaryPlanes)) {
                    for (id<MTLTensorAuxiliaryPlane> p in t.auxiliaryPlanes) {
                        if (p.planeType == MTLTensorPlaneTypeScales) {
                            flags |= ASPF_MTL_TENSOR_INFO_HAS_SCALES_PLANE;
                            break;
                        }
                    }
                }
                out->flags = flags;
                return ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                (void)ex;
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_tensor_get_dims(
    aspf_mtl_t tensor_h, int64_t *out_dims, uint32_t cap, uint32_t *out_rank
) {
    if (out_rank != NULL) { *out_rank = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTensor> t = (id<MTLTensor>)aspf_unwrap(tensor_h);
        if (t == nil || (cap > 0u && out_dims == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        @autoreleasepool {
            @try {
                MTLTensorExtents *dims = t.dimensions;
                uint32_t rank = dims != nil ? (uint32_t)dims.rank : 0u;
                if (out_rank != NULL) { *out_rank = rank; }
                uint32_t n = rank < cap ? rank : cap;
                for (uint32_t i = 0u; i < n; ++i) {
                    out_dims[i] = (int64_t)[dims extentAtDimensionIndex:i];
                }
                return ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                (void)ex;
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl_tensor_get_strides(
    aspf_mtl_t tensor_h, int64_t *out_strides, uint32_t cap,
    uint32_t *out_rank, uint32_t *out_has_strides
) {
    if (out_rank != NULL) { *out_rank = 0u; }
    if (out_has_strides != NULL) { *out_has_strides = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTLTensor> t = (id<MTLTensor>)aspf_unwrap(tensor_h);
        if (t == nil || (cap > 0u && out_strides == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        @autoreleasepool {
            @try {
                MTLTensorExtents *st = t.strides;
                if (st == nil) {
                    return ASPF_M4_ERR_OK;
                }
                uint32_t rank = (uint32_t)st.rank;
                if (out_has_strides != NULL) { *out_has_strides = 1u; }
                if (out_rank != NULL) { *out_rank = rank; }
                uint32_t n = rank < cap ? rank : cap;
                for (uint32_t i = 0u; i < n; ++i) {
                    out_strides[i] = (int64_t)[st extentAtDimensionIndex:i];
                }
                return ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                (void)ex;
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

static int32_t aspf_tensor_cpu_xfer(
    aspf_mtl_t tensor_h, BOOL is_write, BOOL use_plane_sel, uint32_t plane,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank,
    void *buf, uint64_t buf_len, const int64_t *strides
) {
    if (use_plane_sel && !aspf_has_mtl27()) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    if (!aspf_has_mtl26()) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    ASPF_MTL_AVAIL_PUSH
    id<MTLTensor> t = (id<MTLTensor>)aspf_unwrap(tensor_h);
    if (t == nil || buf == NULL || aspf_storage_cpu_inaccessible(t.storageMode)) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    @autoreleasepool {
        @try {
            uint32_t plane_rank = 0u;
            uint32_t plane_bits = 0u;
            uint64_t plane_dims[ASPF_MTL_TENSOR_MAX_RANK];
            int32_t rc = aspf_tensor_plane_shape(t, plane, &plane_rank, plane_dims, &plane_bits);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            rc = aspf_tensor_validate_slice(plane_dims, plane_rank, plane_bits, origin, slice_dims, rank, NULL);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            rc = aspf_tensor_validate_cpu_strides(slice_dims, strides, rank, plane_bits, buf_len);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            MTLTensorExtents *orig_ext = aspf_make_tensor_extents(origin, rank);
            MTLTensorExtents *dim_ext = aspf_make_tensor_extents(slice_dims, rank);
            MTLTensorExtents *st_ext = aspf_make_tensor_extents(strides, rank);
            if (orig_ext == nil || dim_ext == nil || st_ext == nil) {
                return ASPF_M4_ERR_FAILED;
            }
            if (use_plane_sel) {
                MTLTensorPlaneType pt = (MTLTensorPlaneType)(NSInteger)plane;
                if (is_write) {
                    if (!ASPF_RESPONDS(t, replaceSliceOrigin:sliceDimensions:plane:withBytes:strides:)) {
                        return ASPF_M4_ERR_UNSUPPORTED;
                    }
                    [t replaceSliceOrigin:orig_ext sliceDimensions:dim_ext plane:pt withBytes:(const void *)buf strides:st_ext];
                } else {
                    if (!ASPF_RESPONDS(t, getBytes:strides:fromSliceOrigin:sliceDimensions:plane:)) {
                        return ASPF_M4_ERR_UNSUPPORTED;
                    }
                    [t getBytes:buf strides:st_ext fromSliceOrigin:orig_ext sliceDimensions:dim_ext plane:pt];
                }
            } else {
                if (is_write) {
                    [t replaceSliceOrigin:orig_ext sliceDimensions:dim_ext withBytes:(const void *)buf strides:st_ext];
                } else {
                    [t getBytes:buf strides:st_ext fromSliceOrigin:orig_ext sliceDimensions:dim_ext];
                }
            }
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    }
    ASPF_MTL_AVAIL_POP
}

int32_t aspf_mtl_tensor_replace_slice(
    aspf_mtl_t tensor,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank,
    const uint8_t *bytes, uint64_t bytes_len, const int64_t *strides
) {
    return aspf_tensor_cpu_xfer(
        tensor, YES, NO, 0u, origin, slice_dims, rank, (void *)bytes, bytes_len, strides);
}

int32_t aspf_mtl_tensor_get_bytes(
    aspf_mtl_t tensor,
    uint8_t *dst, uint64_t dst_len, const int64_t *strides,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank
) {
    return aspf_tensor_cpu_xfer(
        tensor, NO, NO, 0u, origin, slice_dims, rank, (void *)dst, dst_len, strides);
}

int32_t aspf_mtl_tensor_replace_slice_plane(
    aspf_mtl_t tensor, uint32_t plane,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank,
    const uint8_t *bytes, uint64_t bytes_len, const int64_t *strides
) {
    return aspf_tensor_cpu_xfer(
        tensor, YES, YES, plane, origin, slice_dims, rank, (void *)bytes, bytes_len, strides);
}

int32_t aspf_mtl_tensor_get_bytes_plane(
    aspf_mtl_t tensor, uint32_t plane,
    uint8_t *dst, uint64_t dst_len, const int64_t *strides,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank
) {
    return aspf_tensor_cpu_xfer(
        tensor, NO, YES, plane, origin, slice_dims, rank, (void *)dst, dst_len, strides);
}

static int32_t aspf_compute_enc_copy_tensor_impl(
    aspf_mtl_t enc_h, BOOL use_plane_sel,
    aspf_mtl_t src_h, uint32_t src_plane,
    const int64_t *src_origin, const int64_t *src_dims, uint32_t src_rank,
    aspf_mtl_t dst_h, uint32_t dst_plane,
    const int64_t *dst_origin, const int64_t *dst_dims, uint32_t dst_rank
) {
    if (use_plane_sel && !aspf_has_mtl27()) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    if (!aspf_has_mtl26()) {
        return ASPF_M4_ERR_UNSUPPORTED;
    }
    ASPF_MTL_AVAIL_PUSH
    id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
    id<MTLTensor> src = (id<MTLTensor>)aspf_unwrap(src_h);
    id<MTLTensor> dst = (id<MTLTensor>)aspf_unwrap(dst_h);
    if (enc == nil || src == nil || dst == nil) {
        return ASPF_M4_ERR_INVALID_ARG;
    }
    @autoreleasepool {
        @try {
            uint32_t sp_rank = 0u, sp_bits = 0u, dp_rank = 0u, dp_bits = 0u;
            uint64_t sp_dims[ASPF_MTL_TENSOR_MAX_RANK], dp_dims[ASPF_MTL_TENSOR_MAX_RANK];
            int32_t rc = aspf_tensor_plane_shape(src, src_plane, &sp_rank, sp_dims, &sp_bits);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            rc = aspf_tensor_plane_shape(dst, dst_plane, &dp_rank, dp_dims, &dp_bits);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            if (sp_bits != dp_bits) {
                return ASPF_M4_ERR_INVALID_ARG;
            }
            uint64_t src_elems = 0u, dst_elems = 0u;
            rc = aspf_tensor_validate_slice(sp_dims, sp_rank, sp_bits, src_origin, src_dims, src_rank, &src_elems);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            rc = aspf_tensor_validate_slice(dp_dims, dp_rank, dp_bits, dst_origin, dst_dims, dst_rank, &dst_elems);
            if (rc != ASPF_M4_ERR_OK) { return rc; }
            if (src_elems != dst_elems) {
                return ASPF_M4_ERR_INVALID_ARG;
            }
            MTLTensorExtents *so = aspf_make_tensor_extents(src_origin, src_rank);
            MTLTensorExtents *sd = aspf_make_tensor_extents(src_dims, src_rank);
            MTLTensorExtents *do_ = aspf_make_tensor_extents(dst_origin, dst_rank);
            MTLTensorExtents *dd = aspf_make_tensor_extents(dst_dims, dst_rank);
            if (so == nil || sd == nil || do_ == nil || dd == nil) {
                return ASPF_M4_ERR_FAILED;
            }
            if (use_plane_sel) {
                if (!ASPF_RESPONDS(enc, copyFromTensor:sourceOrigin:sourceDimensions:sourcePlane:toTensor:destinationOrigin:destinationDimensions:destinationPlane:)) {
                    return ASPF_M4_ERR_UNSUPPORTED;
                }
                [enc copyFromTensor:src
                       sourceOrigin:so
                   sourceDimensions:sd
                        sourcePlane:(MTLTensorPlaneType)(NSInteger)src_plane
                           toTensor:dst
                  destinationOrigin:do_
              destinationDimensions:dd
                   destinationPlane:(MTLTensorPlaneType)(NSInteger)dst_plane];
            } else {
                if (!ASPF_RESPONDS(enc, copyFromTensor:sourceOrigin:sourceDimensions:toTensor:destinationOrigin:destinationDimensions:)) {
                    return ASPF_M4_ERR_UNSUPPORTED;
                }
                [enc copyFromTensor:src
                       sourceOrigin:so
                   sourceDimensions:sd
                           toTensor:dst
                  destinationOrigin:do_
              destinationDimensions:dd];
            }
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    }
    ASPF_MTL_AVAIL_POP
}

int32_t aspf_mtl4_compute_enc_copy_tensor(
    aspf_mtl_t enc,
    aspf_mtl_t src, const int64_t *src_origin, const int64_t *src_dims, uint32_t src_rank,
    aspf_mtl_t dst, const int64_t *dst_origin, const int64_t *dst_dims, uint32_t dst_rank
) {
    return aspf_compute_enc_copy_tensor_impl(
        enc, NO, src, 0u, src_origin, src_dims, src_rank, dst, 0u, dst_origin, dst_dims, dst_rank);
}

int32_t aspf_mtl4_compute_enc_copy_tensor_plane(
    aspf_mtl_t enc,
    aspf_mtl_t src, uint32_t src_plane,
    const int64_t *src_origin, const int64_t *src_dims, uint32_t src_rank,
    aspf_mtl_t dst, uint32_t dst_plane,
    const int64_t *dst_origin, const int64_t *dst_dims, uint32_t dst_rank
) {
    return aspf_compute_enc_copy_tensor_impl(
        enc, YES, src, src_plane, src_origin, src_dims, src_rank, dst, dst_plane, dst_origin, dst_dims, dst_rank);
}

int32_t aspf_mtl4_ml_pso_new(
    aspf_mtl_t compiler_h, aspf_mtl_t fn_desc_h,
    const aspf_mtl4_ml_input_dims_t *input_dims, uint32_t input_dims_count,
    const int64_t *all_dims, uint32_t all_dims_len,
    const char *label, aspf_mtl_t *out_pso, char *err, uint32_t err_cap
) {
    if (out_pso != NULL) { *out_pso = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        if (out_pso == NULL || !aspf_handle_req_valid(compiler_h) || !aspf_handle_req_valid(fn_desc_h) ||
            input_dims_count > 1024u || (input_dims_count > 0u && input_dims == NULL) ||
            (all_dims_len > 0u && all_dims == NULL)) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4 ML pipeline arguments");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_h);
        MTL4FunctionDescriptor *fn_desc = aspf_unwrap_fn_desc(fn_desc_h);
        if (compiler == nil || fn_desc == nil) {
            aspf_write_err_cstr(err, err_cap, "invalid MTL4Compiler or MTL4FunctionDescriptor");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (NSClassFromString(@"MTL4MachineLearningPipelineDescriptor") == Nil ||
            !ASPF_RESPONDS(compiler, newMachineLearningPipelineStateWithDescriptor:error:)) {
            aspf_write_err_cstr(err, err_cap, "MTL4MachineLearningPipelineState unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        for (uint32_t i = 0u; i < input_dims_count; ++i) {
            if (input_dims[i]._pad != 0u || input_dims[i].rank > ASPF_MTL_TENSOR_MAX_RANK ||
                input_dims[i].buffer_index > (1u << 16)) {
                aspf_write_err_cstr(err, err_cap, "invalid ML input dimension override entry");
                return ASPF_M4_ERR_INVALID_ARG;
            }
            if ((uint64_t)input_dims[i].dims_offset + (uint64_t)input_dims[i].rank > (uint64_t)all_dims_len) {
                aspf_write_err_cstr(err, err_cap, "ML input dimension override out of bounds");
                return ASPF_M4_ERR_OUT_OF_BOUNDS;
            }
            for (uint32_t d = 0u; d < input_dims[i].rank; ++d) {
                int64_t v = all_dims[input_dims[i].dims_offset + d];
                if (v == 0 || v < -1) {
                    aspf_write_err_cstr(err, err_cap, "ML input dimensions must be > 0 or -1 (dynamic)");
                    return ASPF_M4_ERR_INVALID_ARG;
                }
            }
        }
        @autoreleasepool {
            @try {
                MTL4MachineLearningPipelineDescriptor *desc = [MTL4MachineLearningPipelineDescriptor new];
                if (desc == nil) {
                    aspf_write_err_cstr(err, err_cap, "MTL4MachineLearningPipelineDescriptor allocation failed");
                    return ASPF_M4_ERR_FAILED;
                }
                desc.machineLearningFunctionDescriptor = fn_desc;
                NSString *ns_label = aspf_nsstr_opt(label);
                if (ns_label != nil) { desc.label = ns_label; }
                for (uint32_t i = 0u; i < input_dims_count; ++i) {
                    uint32_t r = input_dims[i].rank;
                    const int64_t *vals = r > 0u ? &all_dims[input_dims[i].dims_offset] : NULL;
                    MTLTensorExtents *ext = aspf_make_tensor_extents(vals, r);
                    if (ext == nil) {
                        aspf_write_err_cstr(err, err_cap, "MTLTensorExtents allocation failed for ML input");
                        return ASPF_M4_ERR_FAILED;
                    }
                    [desc setInputDimensions:ext atBufferIndex:(NSInteger)input_dims[i].buffer_index];
                }
                NSError *ns_err = nil;
                id<MTL4MachineLearningPipelineState> pso =
                    [compiler newMachineLearningPipelineStateWithDescriptor:desc error:&ns_err];
                if (pso == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newMachineLearningPipelineStateWithDescriptor:error: returned nil");
                    return ASPF_M4_ERR_FAILED;
                }
                *out_pso = aspf_wrap(pso);
                return *out_pso != 0u ? ASPF_M4_ERR_OK : ASPF_M4_ERR_FAILED;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newMachineLearningPipelineStateWithDescriptor:error:");
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4MachineLearningPipelineState requires macOS 26.0 / iOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

uint64_t aspf_mtl4_ml_pso_intermediates_heap_size(aspf_mtl_t pso_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4MachineLearningPipelineState> pso = (id<MTL4MachineLearningPipelineState>)aspf_unwrap(pso_h);
        if (pso == nil || !ASPF_RESPONDS(pso, intermediatesHeapSize)) {
            return 0u;
        }
        @try {
            return (uint64_t)pso.intermediatesHeapSize;
        } @catch (NSException *ex) {
            (void)ex;
            return 0u;
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

uint32_t aspf_mtl4_ml_pso_binding_count(aspf_mtl_t pso_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4MachineLearningPipelineState> pso = (id<MTL4MachineLearningPipelineState>)aspf_unwrap(pso_h);
        if (pso == nil || !ASPF_RESPONDS(pso, reflection)) {
            return 0u;
        }
        @autoreleasepool {
            @try {
                MTL4MachineLearningPipelineReflection *refl = pso.reflection;
                NSUInteger count = refl != nil ? refl.bindings.count : 0u;
                return count > UINT32_MAX ? UINT32_MAX : (uint32_t)count;
            } @catch (NSException *ex) {
                (void)ex;
                return 0u;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return 0u;
}

int32_t aspf_mtl4_ml_pso_binding_info(
    aspf_mtl_t pso_h, uint32_t binding_ordinal,
    aspf_mtl4_ml_binding_info_t *out_info,
    char *name_buf, uint32_t name_cap,
    int64_t *dims_out, uint32_t dims_cap
) {
    if (out_info != NULL) { memset(out_info, 0, sizeof(*out_info)); }
    if (name_buf != NULL && name_cap > 0u) { name_buf[0] = '\0'; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4MachineLearningPipelineState> pso = (id<MTL4MachineLearningPipelineState>)aspf_unwrap(pso_h);
        if (pso == nil || out_info == NULL || (dims_cap > 0u && dims_out == NULL)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(pso, reflection)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            @try {
                MTL4MachineLearningPipelineReflection *refl = pso.reflection;
                NSArray<id<MTLBinding>> *bindings = refl != nil ? refl.bindings : nil;
                if (bindings == nil || (NSUInteger)binding_ordinal >= bindings.count) {
                    return ASPF_M4_ERR_OUT_OF_BOUNDS;
                }
                id<MTLBinding> b = [bindings objectAtIndex:(NSUInteger)binding_ordinal];
                out_info->binding_type = (uint32_t)b.type;
                out_info->binding_index = b.index > UINT32_MAX ? UINT32_MAX : (uint32_t)b.index;
                out_info->access = (uint32_t)b.access;
                uint32_t flags = 0u;
                if (b.used) { flags |= ASPF_MTL4_ML_BINDING_USED; }
                if (b.argument) { flags |= ASPF_MTL4_ML_BINDING_ARGUMENT; }
                NSString *name = b.name;
                const char *utf8 = name != nil ? [name UTF8String] : NULL;
                if (utf8 != NULL) {
                    size_t len = strlen(utf8);
                    (void)aspf_copy_utf8_trunc(name_buf, name_cap, utf8, len);
                    out_info->name_len = len > UINT32_MAX ? UINT32_MAX : (uint32_t)len;
                }
                if (b.type == MTLBindingTypeTensor &&
                    ASPF_RESPONDS(b, tensorDataType) &&
                    ASPF_RESPONDS(b, dimensions)) {
                    id<MTLTensorBinding> tb = (id<MTLTensorBinding>)b;
                    out_info->tensor_data_type = (uint32_t)tb.tensorDataType;
                    if (ASPF_RESPONDS(tb, indexType)) {
                        out_info->index_type = (uint32_t)tb.indexType;
                    }
                    MTLTensorExtents *dims = tb.dimensions;
                    if (dims != nil) {
                        flags |= ASPF_MTL4_ML_BINDING_HAS_DIMENSIONS;
                        uint32_t r = (uint32_t)dims.rank;
                        out_info->rank = r;
                        uint32_t n = r < dims_cap ? r : dims_cap;
                        for (uint32_t i = 0u; i < n; ++i) {
                            dims_out[i] = (int64_t)[dims extentAtDimensionIndex:i];
                        }
                    }
                    if (aspf_has_mtl27() && ASPF_RESPONDS(tb, auxiliaryPlanes)) {
                        if (tb.auxiliaryPlanes.count > 0u) {
                            flags |= ASPF_MTL4_ML_BINDING_HAS_AUX_PLANES;
                        }
                    }
                }
                out_info->flags = flags;
                return ASPF_M4_ERR_OK;
            } @catch (NSException *ex) {
                (void)ex;
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_ml_enc_begin(aspf_mtl_t cb_h, aspf_mtl_t *out_enc, char *err, uint32_t err_cap) {
    if (out_enc != NULL) { *out_enc = 0u; }
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb == nil || out_enc == NULL) {
            aspf_write_err_cstr(err, err_cap, "null MTL4CommandBuffer or out_enc");
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(cb, machineLearningCommandEncoder)) {
            aspf_write_err_cstr(err, err_cap, "machineLearningCommandEncoder unavailable");
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @autoreleasepool {
            @try {
                id<MTL4MachineLearningCommandEncoder> enc = [cb machineLearningCommandEncoder];
                if (enc == nil) {
                    aspf_write_err_cstr(err, err_cap, "machineLearningCommandEncoder returned nil");
                    return ASPF_M4_ERR_FAILED;
                }
                *out_enc = aspf_wrap(enc);
                return *out_enc != 0u ? ASPF_M4_ERR_OK : ASPF_M4_ERR_FAILED;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "machineLearningCommandEncoder");
                return ASPF_M4_ERR_FAILED;
            }
        }
    ASPF_MTL_AVAIL_POP }
    aspf_write_err_cstr(err, err_cap, "MTL4MachineLearningCommandEncoder requires macOS 26.0 / iOS 26.0+");
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_ml_enc_set_pso(aspf_mtl_t enc_h, aspf_mtl_t pso_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4MachineLearningCommandEncoder> enc = (id<MTL4MachineLearningCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4MachineLearningPipelineState> pso = (id<MTL4MachineLearningPipelineState>)aspf_unwrap(pso_h);
        if (enc == nil || pso == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, setPipelineState:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @try {
            [enc setPipelineState:pso];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_ml_enc_set_arg_table(aspf_mtl_t enc_h, aspf_mtl_t tbl_opt) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4MachineLearningCommandEncoder> enc = (id<MTL4MachineLearningCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || !aspf_handle_opt_valid(tbl_opt)) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, setArgumentTable:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        id<MTL4ArgumentTable> tbl = tbl_opt != 0u ? (id<MTL4ArgumentTable>)aspf_unwrap(tbl_opt) : nil;
        @try {
            [enc setArgumentTable:tbl];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}

int32_t aspf_mtl4_ml_enc_dispatch(aspf_mtl_t enc_h, aspf_mtl_t heap_h) {
    if (__builtin_expect(aspf_has_mtl26(), 1)) { ASPF_MTL_AVAIL_PUSH
        id<MTL4MachineLearningCommandEncoder> enc = (id<MTL4MachineLearningCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLHeap> heap = (id<MTLHeap>)aspf_unwrap(heap_h);
        if (enc == nil || heap == nil) {
            return ASPF_M4_ERR_INVALID_ARG;
        }
        if (!ASPF_RESPONDS(enc, dispatchNetworkWithIntermediatesHeap:)) {
            return ASPF_M4_ERR_UNSUPPORTED;
        }
        @try {
            [enc dispatchNetworkWithIntermediatesHeap:heap];
            return ASPF_M4_ERR_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_M4_ERR_FAILED;
        }
    ASPF_MTL_AVAIL_POP }
    return ASPF_M4_ERR_UNSUPPORTED;
}
