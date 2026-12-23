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
#include <stdatomic.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <sys/sysctl.h>

#if TARGET_OS_OSX
#include <IOKit/IOKitLib.h>
#elif TARGET_OS_IPHONE
#include <os/proc.h>
#endif

extern void *objc_autoreleasePoolPush(void);
extern void  objc_autoreleasePoolPop(void *pool);

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------
static inline aspf_mtl_t aspf_wrap(id obj) {
    if (obj == nil) {
        return 0;
    }
    return (aspf_mtl_t)(uintptr_t)CFBridgingRetain(obj);
}

static inline id aspf_unwrap(aspf_mtl_t h) {
    if (h == 0) {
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
            if (@available(macOS 27.0, iOS 27.0, *)) {
                opts.languageVersion = MTLLanguageVersion4_1;
            } else {
                aspf_write_err_cstr(err, err_cap, "MSL 4.1 requires macOS 27.0 / iOS 27.0 or later");
                return nil;
            }
        } else if (lang_version == 0x40000u) {
            if (@available(macOS 26.0, iOS 26.0, *)) {
                opts.languageVersion = MTLLanguageVersion4_0;
            } else {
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
        if (@available(macOS 27.0, iOS 27.0, *)) {
            if ([opts respondsToSelector:@selector(setFloatingPointConversionRoundingMode:)]) {
                opts.floatingPointConversionRoundingMode = MTLFloatingPointConversionRoundingModeTowardZero;
                applied = YES;
            }
        }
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
    if (obj == 0) {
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        return [dev supportsFamily:MTLGPUFamilyMetal4] ? 1 : 0;
    }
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
            if (@available(macOS 26.0, iOS 26.0, *)) {
                if ([dev respondsToSelector:@selector(newCommandBuffer)]) {
                    id<MTL4CommandBuffer> cb = [dev newCommandBuffer];
                    if (cb != nil && aspf_has_gpu_debug_wrapper(cb)) {
                        active = YES;
                    }
                }
            }
        }
        objc_setAssociatedObject(dev, &kAspfShaderValKey, active ? @YES : @NO, OBJC_ASSOCIATION_RETAIN);
        return active ? 1 : 0;
    }
}

uint64_t aspf_mtl_allocation_size(aspf_mtl_t alloc_h) {
    id obj = aspf_unwrap(alloc_h);
    if (obj == nil || ![obj respondsToSelector:@selector(allocatedSize)]) {
        return 0;
    }
    return (uint64_t)[(id<MTLAllocation>)obj allocatedSize];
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
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    if (set == nil || allocs == NULL || count == 0) {
        return;
    }
    aspf_residency_mutate_batch(set, allocs, count, YES);
}

void aspf_mtl_residency_remove_batch(aspf_mtl_t set_h, const aspf_mtl_t *allocs, uint32_t count) {
    id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
    if (set == nil || allocs == NULL || count == 0) {
        return;
    }
    aspf_residency_mutate_batch(set, allocs, count, NO);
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
aspf_mtl_t aspf_mtl4_queue_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (@available(macOS 26.0, iOS 26.0, *)) {
        @autoreleasepool {
            return aspf_wrap([dev newMTL4CommandQueue]);
        }
    }
    return 0;
}

void aspf_mtl4_queue_add_residency(aspf_mtl_t q_h, aspf_mtl_t set_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (q != nil && set != nil) {
            [q addResidencySet:set];
        }
    }
}

void aspf_mtl4_queue_remove_residency(aspf_mtl_t q_h, aspf_mtl_t set_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (q != nil && set != nil) {
            [q removeResidencySet:set];
        }
    }
}

void aspf_mtl4_queue_signal_event(aspf_mtl_t q_h, aspf_mtl_t ev_h, uint64_t value) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLEvent> ev = (id<MTLEvent>)aspf_unwrap(ev_h);
        if (q != nil && ev != nil) {
            [q signalEvent:ev value:value];
        }
    }
}

void aspf_mtl4_queue_wait_event(aspf_mtl_t q_h, aspf_mtl_t ev_h, uint64_t value) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLEvent> ev = (id<MTLEvent>)aspf_unwrap(ev_h);
        if (q != nil && ev != nil) {
            [q waitForEvent:ev value:value];
        }
    }
}

void aspf_mtl4_queue_signal_drawable(aspf_mtl_t q_h, aspf_mtl_t drawable_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLDrawable> dr = (id<MTLDrawable>)aspf_unwrap(drawable_h);
        if (q != nil && dr != nil) {
            [q signalDrawable:dr];
        }
    }
}

void aspf_mtl4_queue_wait_drawable(aspf_mtl_t q_h, aspf_mtl_t drawable_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        id<MTLDrawable> dr = (id<MTLDrawable>)aspf_unwrap(drawable_h);
        if (q != nil && dr != nil) {
            [q waitForDrawable:dr];
        }
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0) {
            return -1;
        }
        if (optional_inflight_atomic_addr != 0 && (optional_inflight_atomic_addr & 7u) != 0) {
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
            return aspf_mtl4_commit_impl(q, cbs, count, opts, NULL, 0) ? 0 : -1;
        }
    }
    return -1;
}

int32_t aspf_mtl4_queue_commit_sync(
    aspf_mtl_t q_h, const aspf_mtl_t *cbs, uint32_t count,
    char *err, uint32_t err_cap
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0) {
            aspf_write_err_cstr(err, err_cap, "invalid queue or empty command buffer slice");
            return -1;
        }
        @autoreleasepool {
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return -1;
}

aspf_mtl_t aspf_mtl4_allocator_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (@available(macOS 26.0, iOS 26.0, *)) {
        @autoreleasepool {
            return aspf_wrap([dev newCommandAllocator]);
        }
    }
    return 0;
}

void aspf_mtl4_allocator_reset(aspf_mtl_t alloc_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)aspf_unwrap(alloc_h);
        if (alloc != nil) {
            [alloc reset];
        }
    }
}

uint64_t aspf_mtl4_allocator_allocated_size(aspf_mtl_t alloc_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)aspf_unwrap(alloc_h);
        return alloc != nil ? [alloc allocatedSize] : 0;
    }
    return 0;
}

aspf_mtl_t aspf_mtl4_cb_new(aspf_mtl_t dev_h) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    if (@available(macOS 26.0, iOS 26.0, *)) {
        @autoreleasepool {
            return aspf_wrap([dev newCommandBuffer]);
        }
    }
    return 0;
}

void aspf_mtl4_cb_begin(aspf_mtl_t cb_h, aspf_mtl_t alloc_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTL4CommandAllocator> alloc = (id<MTL4CommandAllocator>)aspf_unwrap(alloc_h);
        if (cb != nil && alloc != nil) {
            [cb beginCommandBufferWithAllocator:alloc];
        }
    }
}

void aspf_mtl4_cb_end(aspf_mtl_t cb_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb != nil) {
            [cb endCommandBuffer];
        }
    }
}

void aspf_mtl4_cb_use_residency(aspf_mtl_t cb_h, aspf_mtl_t set_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTLResidencySet> set = (id<MTLResidencySet>)aspf_unwrap(set_h);
        if (cb != nil && set != nil) {
            [cb useResidencySet:set];
        }
    }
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
        return aspf_wrap([dev newSharedEvent]);
    }
}

uint64_t aspf_mtl_event_signaled_value(aspf_mtl_t ev_h) {
    id<MTLSharedEvent> ev = (id<MTLSharedEvent>)aspf_unwrap(ev_h);
    return ev != nil ? [ev signaledValue] : 0;
}

void aspf_mtl_event_set_signaled_value(aspf_mtl_t ev_h, uint64_t val) {
    id<MTLSharedEvent> ev = (id<MTLSharedEvent>)aspf_unwrap(ev_h);
    if (ev != nil) {
        [ev setSignaledValue:val];
    }
}

int32_t aspf_mtl_event_wait_ms(aspf_mtl_t ev_h, uint64_t val, uint64_t timeout_ms) {
    id<MTLSharedEvent> ev = (id<MTLSharedEvent>)aspf_unwrap(ev_h);
    if (ev == nil) {
        return -1;
    }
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
    if ((completed_addr != 0 && (completed_addr & 7u) != 0) ||
        (global_epoch_addr != 0 && (global_epoch_addr & 7u) != 0) ||
        (armed_addr != 0 && (armed_addr & 7u) != 0)) {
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice");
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_compiler_new(aspf_mtl_t dev_h, char *err, uint32_t err_cap) {
    return aspf_mtl4_compiler_new_with_serializer(dev_h, 0, NULL, err, err_cap);
}

aspf_mtl_t aspf_mtl4_archive_new_from_path(aspf_mtl_t dev_h, const char *path, char *err, uint32_t err_cap) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

aspf_mtl_t aspf_mtl4_serializer_new(aspf_mtl_t dev_h, uint32_t config_flags, char *err, uint32_t err_cap) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

int32_t aspf_mtl4_serializer_write_path(aspf_mtl_t ser_h, const char *path, char *err, uint32_t err_cap) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return -1;
}

aspf_mtl_t aspf_mtl4_binary_fn_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt,
    aspf_mtl_t lib_h, const char *fn_name, const char *out_name,
    uint32_t options, char *err, uint32_t err_cap
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if ((compiler == nil && archive == nil) || lib == nil || !aspf_cstr_nonempty(fn_name)) {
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

uint32_t aspf_mtl4_binary_fn_type(aspf_mtl_t bfn_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4BinaryFunction> bfn = (id<MTL4BinaryFunction>)aspf_unwrap(bfn_h);
        return bfn != nil ? (uint32_t)[bfn functionType] : 0;
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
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
        if (@available(macOS 27.0, iOS 27.0, *)) {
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
        }
    });
    return supported;
}

int32_t aspf_mtl_supports_rtz_fp_conversion(void) {
    static dispatch_once_t once;
    static int32_t avail = 0;
    dispatch_once(&once, ^{
        if (@available(macOS 27.0, iOS 27.0, *)) {
            @autoreleasepool {
                // MTLCompileOptions is a class cluster (alloc yields MTLCompileOptionsInternal),
                // so probe an instance rather than [MTLCompileOptions instancesRespondToSelector:].
                MTLCompileOptions *opts = [MTLCompileOptions new];
                avail = (opts != nil && [opts respondsToSelector:@selector(setFloatingPointConversionRoundingMode:)]) ? 1 : 0;
            }
        }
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
        return -1;
    }
    return 0;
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
        return -1;
    }
    return 0;
}

int32_t aspf_mtl_supports_tex_view_min_lod(void) {
    static dispatch_once_t once;
    static int32_t avail = 0;
    dispatch_once(&once, ^{
        if (@available(macOS 27.0, iOS 27.0, *)) {
            Class cls = NSClassFromString(@"MTLTextureViewDescriptor");
            if (cls != Nil && [cls instancesRespondToSelector:@selector(setMinLOD:)]) {
                avail = 1;
            }
        }
    });
    return avail;
}

uint32_t aspf_mtl_supports_compute_scheduling(void) {
    static dispatch_once_t once;
    static uint32_t mask = 0;
    dispatch_once(&once, ^{
        if (@available(macOS 27.0, iOS 27.0, *)) {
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
        }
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
            if (@available(macOS 27.0, iOS 27.0, *)) {
                if (!aspf_mtl_supports_tex_view_min_lod() ||
                    ![tex respondsToSelector:@selector(newTextureViewWithDescriptor:)]) {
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
            }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setAddress:gpu_addr atIndex:(NSUInteger)idx];
        }
    }
}

void aspf_mtl4_arg_table_set_texture(aspf_mtl_t tbl_h, uint64_t res_id, uint32_t idx) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setTexture:aspf_resource_id_from_u64(res_id) atIndex:(NSUInteger)idx];
        }
    }
}

void aspf_mtl4_arg_table_set_sampler(aspf_mtl_t tbl_h, uint64_t res_id, uint32_t idx) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setSamplerState:aspf_resource_id_from_u64(res_id) atIndex:(NSUInteger)idx];
        }
    }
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

API_AVAILABLE(macos(26.0), ios(26.0))
static BOOL aspf_check_compiler_serializer(
    id<MTL4Compiler> compiler, aspf_mtl_t serializer_opt, char *err, uint32_t err_cap
) {
    if (serializer_opt == 0) {
        return YES;
    }
    id expected = aspf_unwrap(serializer_opt);
    if (compiler == nil || compiler.pipelineDataSetSerializer != expected) {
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
    const aspf_mtl_vtx_layout_t *layouts_v1, const aspf_mtl_vtx_layout_v2_t *layouts_v2, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts, BOOL is_v2,
    const char *label, char *err, uint32_t err_cap
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> vs_lib = (id<MTLLibrary>)aspf_unwrap(vs_lib_h);
        if ((compiler == nil && archive == nil) || vs_lib == nil || !aspf_cstr_nonempty(vs_name) || opts == NULL) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO arguments (need compiler/archive and vertex function)");
            return 0;
        }
        BOOL has_fs_lib = (fs_lib_opt != 0);
        BOOL has_fs_name = aspf_cstr_nonempty(fs_name_opt);
        if (has_fs_lib != has_fs_name) {
            aspf_write_err_cstr(err, err_cap, "mismatched fragment library and fragment function name");
            return 0;
        }
        if ((attr_count > 0 && attrs == NULL) ||
            (layout_count > 0 && (is_v2 ? (layouts_v2 == NULL) : (layouts_v1 == NULL))) ||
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
            uint32_t bi = is_v2 ? layouts_v2[i].buffer_index : layouts_v1[i].buffer_index;
            if (bi >= 31u) {
                aspf_write_err_cstr(err, err_cap, "vertex layout buffer_index >= 31");
                return 0;
            }
            if (is_v2) {
                uint32_t sf = layouts_v2[i].step_function;
                uint32_t sr = layouts_v2[i].step_rate;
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
                            if (is_v2) {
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
    }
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
        attrs, attr_count, layouts, NULL, layout_count,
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
        attrs, attr_count, NULL, layouts, layout_count,
        colors, color_count, opts, YES, label, err, err_cap
    );
}

static aspf_mtl_t aspf_mtl4_compute_pso_impl(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t lib_h, const char *fn_name,
    const aspf_mtl4_compute_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if ((compiler == nil && archive == nil) || lib == nil || !aspf_cstr_nonempty(fn_name) || opts == NULL) {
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
                        if (@available(macOS 27.0, iOS 27.0, *)) {
                            if (![desc respondsToSelector:@selector(setForwardProgressUsage:)]) {
                                aspf_write_err_cstr(err, err_cap, "setForwardProgressUsage: unavailable on this OS");
                                ready = NO;
                            } else {
                                desc.forwardProgressUsage = (MTLForwardProgressUsage)(NSInteger)opts->forward_progress;
                            }
                        } else {
                            aspf_write_err_cstr(err, err_cap, "forwardProgressUsage requires macOS 27.0 / iOS 27.0 or later");
                            ready = NO;
                        }
                    }
                }
                if (ready && opts->contention_relief >= 0) {
                    if (@available(macOS 27.0, iOS 27.0, *)) {
                        if (![desc respondsToSelector:@selector(setContentionRelief:)]) {
                            aspf_write_err_cstr(err, err_cap, "setContentionRelief: unavailable on this OS");
                            ready = NO;
                        } else {
                            desc.contentionRelief = (MTLContentionRelief)(NSInteger)opts->contention_relief;
                        }
                    } else {
                        aspf_write_err_cstr(err, err_cap, "contentionRelief requires macOS 27.0 / iOS 27.0 or later");
                        ready = NO;
                    }
                }
                if (ready && opts->persistent_kernel != 0) {
                    if (@available(macOS 27.0, iOS 27.0, *)) {
                        if (![desc respondsToSelector:@selector(setOptimizeForPersistentKernel:)]) {
                            aspf_write_err_cstr(err, err_cap, "setOptimizeForPersistentKernel: unavailable on this OS");
                            ready = NO;
                        } else {
                            desc.optimizeForPersistentKernel = YES;
                        }
                    } else {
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
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    return 0;
}

void aspf_mtl4_render_enc_set_pso(aspf_mtl_t enc_h, aspf_mtl_t pso_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLRenderPipelineState> pso = (id<MTLRenderPipelineState>)aspf_unwrap(pso_h);
        if (enc != nil && pso != nil) {
            [enc setRenderPipelineState:pso];
        }
    }
}

void aspf_mtl4_render_enc_set_arg_table(aspf_mtl_t enc_h, aspf_mtl_t tbl_h, uint32_t stages) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (enc != nil) {
            [enc setArgumentTable:tbl atStages:(MTLRenderStages)(NSUInteger)stages];
        }
    }
}

void aspf_mtl4_render_enc_set_viewport(aspf_mtl_t enc_h, double x, double y, double w, double h, double znear, double zfar) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            MTLViewport vp = { x, y, w, h, znear, zfar };
            [enc setViewport:vp];
        }
    }
}

void aspf_mtl4_render_enc_set_scissor(aspf_mtl_t enc_h, uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            MTLScissorRect sr = { (NSUInteger)x, (NSUInteger)y, (NSUInteger)w, (NSUInteger)h };
            [enc setScissorRect:sr];
        }
    }
}

void aspf_mtl4_render_enc_set_cull_winding(aspf_mtl_t enc_h, uint32_t cull_mode, uint32_t winding) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setCullMode:(MTLCullMode)(NSUInteger)cull_mode];
            [enc setFrontFacingWinding:(MTLWinding)(NSUInteger)winding];
        }
    }
}

void aspf_mtl4_render_enc_draw(aspf_mtl_t enc_h, uint32_t prim_type, uint32_t vstart, uint32_t vcount) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                    vertexStart:(NSUInteger)vstart
                    vertexCount:(NSUInteger)vcount];
        }
    }
}

void aspf_mtl4_render_enc_draw_indexed(aspf_mtl_t enc_h, uint32_t prim_type, uint32_t idx_count, uint32_t idx_type, uint64_t idx_gpu_addr, uint64_t idx_len) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawIndexedPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                            indexCount:(NSUInteger)idx_count
                             indexType:(MTLIndexType)(NSUInteger)idx_type
                           indexBuffer:idx_gpu_addr
                     indexBufferLength:(NSUInteger)idx_len];
        }
    }
}

void aspf_mtl4_enc_end(aspf_mtl_t enc_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc endEncoding];
        }
    }
}

void aspf_mtl4_enc_barrier_after_queue_stages(aspf_mtl_t enc_h, uint64_t after_stages, uint64_t before_stages, uint32_t visibility) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc barrierAfterQueueStages:(MTLStages)(NSUInteger)after_stages
                            beforeStages:(MTLStages)(NSUInteger)before_stages
                       visibilityOptions:(MTL4VisibilityOptions)(NSUInteger)visibility];
        }
    }
}

void aspf_mtl4_enc_barrier_after_stages(aspf_mtl_t enc_h, uint64_t after_stages, uint64_t before_queue_stages, uint32_t visibility) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc barrierAfterStages:(MTLStages)(NSUInteger)after_stages
                  beforeQueueStages:(MTLStages)(NSUInteger)before_queue_stages
                  visibilityOptions:(MTL4VisibilityOptions)(NSUInteger)visibility];
        }
    }
}

void aspf_mtl4_enc_barrier_after_encoder_stages(aspf_mtl_t enc_h, uint64_t after_stages, uint64_t before_stages, uint32_t visibility) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc barrierAfterEncoderStages:(MTLStages)(NSUInteger)after_stages
                       beforeEncoderStages:(MTLStages)(NSUInteger)before_stages
                         visibilityOptions:(MTL4VisibilityOptions)(NSUInteger)visibility];
        }
    }
}

void aspf_mtl4_enc_update_fence(aspf_mtl_t enc_h, aspf_mtl_t fence_h, uint64_t after_stages) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(fence_h);
        if (enc != nil && fence != nil) {
            [enc updateFence:fence afterEncoderStages:(MTLStages)(NSUInteger)after_stages];
        }
    }
}

void aspf_mtl4_enc_wait_fence(aspf_mtl_t enc_h, aspf_mtl_t fence_h, uint64_t before_stages) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        id<MTLFence> fence = (id<MTLFence>)aspf_unwrap(fence_h);
        if (enc != nil && fence != nil) {
            [enc waitForFence:fence beforeEncoderStages:(MTLStages)(NSUInteger)before_stages];
        }
    }
}

aspf_mtl_t aspf_mtl4_compute_enc_begin(aspf_mtl_t cb_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    return 0;
}

void aspf_mtl4_compute_enc_set_pso(aspf_mtl_t enc_h, aspf_mtl_t pso_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLComputePipelineState> pso = (id<MTLComputePipelineState>)aspf_unwrap(pso_h);
        if (enc != nil && pso != nil) {
            [enc setComputePipelineState:pso];
        }
    }
}

void aspf_mtl4_compute_enc_set_arg_table(aspf_mtl_t enc_h, aspf_mtl_t tbl_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (enc != nil) {
            [enc setArgumentTable:tbl];
        }
    }
}

void aspf_mtl4_compute_enc_set_tg_mem(aspf_mtl_t enc_h, uint32_t len, uint32_t idx) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setThreadgroupMemoryLength:(NSUInteger)len atIndex:(NSUInteger)idx];
        }
    }
}

void aspf_mtl4_compute_enc_dispatch(aspf_mtl_t enc_h, uint32_t gx, uint32_t gy, uint32_t gz, uint32_t tx, uint32_t ty, uint32_t tz) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)gx, (NSUInteger)gy, (NSUInteger)gz)
                threadsPerThreadgroup:MTLSizeMake((NSUInteger)tx, (NSUInteger)ty, (NSUInteger)tz)];
        }
    }
}

void aspf_mtl4_compute_enc_dispatch_threads(aspf_mtl_t enc_h, uint32_t gx, uint32_t gy, uint32_t gz, uint32_t tx, uint32_t ty, uint32_t tz) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc dispatchThreads:MTLSizeMake((NSUInteger)gx, (NSUInteger)gy, (NSUInteger)gz)
           threadsPerThreadgroup:MTLSizeMake((NSUInteger)tx, (NSUInteger)ty, (NSUInteger)tz)];
        }
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        @autoreleasepool {
            if ([layer respondsToSelector:@selector(residencySet)]) {
                return aspf_wrap(layer.residencySet);
            }
        }
    }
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
        [drawable present];
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        Class cls = NSClassFromString(@"MTLFXSpatialScalerDescriptor");
        if (cls != Nil && [cls respondsToSelector:@selector(supportsMetal4FX:)]) {
            return [MTLFXSpatialScalerDescriptor supportsMetal4FX:dev] ? 1 : 0;
        }
    }
    return 0;
}

aspf_mtl_t aspf_mtl4fx_spatial_new(
    aspf_mtl_t dev_h, aspf_mtl_t compiler_h,
    uint32_t in_w, uint32_t in_h, uint32_t out_w, uint32_t out_h,
    uint32_t color_fmt, uint32_t out_fmt, uint32_t color_mode
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    return 0;
}

void aspf_mtl4fx_spatial_encode(
    aspf_mtl_t scaler_h, aspf_mtl_t cb_h, aspf_mtl_t color_tex_h, aspf_mtl_t out_tex_h,
    uint32_t content_w, uint32_t content_h, aspf_mtl_t fence_opt_h
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4FXSpatialScaler> scaler = (id<MTL4FXSpatialScaler>)aspf_unwrap(scaler_h);
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        id<MTLTexture> color_tex = (id<MTLTexture>)aspf_unwrap(color_tex_h);
        id<MTLTexture> out_tex = (id<MTLTexture>)aspf_unwrap(out_tex_h);
        if (scaler == nil || cb == nil || color_tex == nil || out_tex == nil) {
            return;
        }
        @autoreleasepool {
            BOOL has_fence = [scaler respondsToSelector:@selector(setFence:)];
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
    }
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
    if (dev != nil && [dev respondsToSelector:@selector(supportsBCTextureCompression)]) {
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        if ([dev respondsToSelector:@selector(queryTimestampFrequency)]) {
            return [dev queryTimestampFrequency];
        }
    }
    return 0;
}

// ---------------------------------------------------------------------------
// v2: Resource / object labels, introspection & buffer-backed textures (5)
// ---------------------------------------------------------------------------
void aspf_mtl_object_set_label(aspf_mtl_t obj_h, const char *label) {
    id obj = aspf_unwrap(obj_h);
    if (obj == nil || ![obj respondsToSelector:@selector(setLabel:)]) {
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
    if (obj == nil || ![obj respondsToSelector:@selector(storageMode)]) {
        return 0;
    }
    return (uint32_t)[(id<MTLResource>)obj storageMode];
}

uint32_t aspf_mtl_resource_options(aspf_mtl_t res_h) {
    id obj = aspf_unwrap(res_h);
    if (obj == nil || ![obj respondsToSelector:@selector(resourceOptions)]) {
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
                    if (@available(macOS 26.0, iOS 26.0, *)) {
                        if ([hd respondsToSelector:@selector(setMaxCompatiblePlacementSparsePageSize:)]) {
                            hd.maxCompatiblePlacementSparsePageSize = (MTLSparsePageSize)(NSInteger)desc->max_sparse_page_size;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setMaxCompatiblePlacementSparsePageSize: unavailable on this OS");
                            ready = NO;
                        }
                    } else {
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        if (NSClassFromString(@"MTLResourceViewPoolDescriptor") != Nil &&
            [dev respondsToSelector:@selector(newTextureViewPoolWithDescriptor:error:)]) {
            return 1;
        }
    }
    return 0;
}

aspf_mtl_t aspf_mtl_tex_view_pool_new(
    aspf_mtl_t dev_h, uint32_t view_count, const char *label, char *err, uint32_t err_cap
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    aspf_write_err_cstr(err, err_cap, "MTLTextureViewPool requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

uint64_t aspf_mtl_tex_view_pool_set(aspf_mtl_t pool_h, aspf_mtl_t tex_h, uint32_t index) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
    return 0;
}

uint64_t aspf_mtl_tex_view_pool_set_desc(
    aspf_mtl_t pool_h, aspf_mtl_t tex_h, uint32_t pixel_format, uint32_t tex_type,
    uint32_t level_loc, uint32_t level_len, uint32_t slice_loc, uint32_t slice_len,
    uint32_t swizzle_rgba_packed, float min_lod, uint32_t index
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
                        if (@available(macOS 27.0, iOS 27.0, *)) {
                            if (!aspf_mtl_supports_tex_view_min_lod() ||
                                ![vd respondsToSelector:@selector(setMinLOD:)]) {
                                ready = NO;
                            } else {
                                vd.minLOD = min_lod;
                            }
                        } else {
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
    }
    return 0;
}

uint64_t aspf_mtl_tex_view_pool_set_buffer(
    aspf_mtl_t pool_h, aspf_mtl_t buf_h, const aspf_mtl_tex_desc_t *desc,
    uint64_t offset, uint64_t bytes_per_row, uint32_t index
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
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
                    if (@available(macOS 26.0, iOS 26.0, *)) {
                        if ([sd respondsToSelector:@selector(setReductionMode:)]) {
                            sd.reductionMode = (MTLSamplerReductionMode)(NSUInteger)desc->reduction_mode;
                        } else {
                            aspf_write_err_cstr(err, err_cap, "setReductionMode: unavailable on this OS");
                            ready = NO;
                        }
                    } else {
                        aspf_write_err_cstr(err, err_cap, "sampler reductionMode requires macOS 26.0 / iOS 26.0 or later");
                        ready = NO;
                    }
                }
            }
            if (ready && desc->lod_bias != 0.0f) {
                if (@available(macOS 26.0, iOS 26.0, *)) {
                    if ([sd respondsToSelector:@selector(setLodBias:)]) {
                        sd.lodBias = desc->lod_bias;
                    } else {
                        aspf_write_err_cstr(err, err_cap, "setLodBias: unavailable on this OS");
                        ready = NO;
                    }
                } else {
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ArgumentTable> tbl = (id<MTL4ArgumentTable>)aspf_unwrap(tbl_h);
        if (tbl != nil) {
            [tbl setAddress:gpu_addr attributeStride:(NSUInteger)stride atIndex:(NSUInteger)idx];
        }
    }
}

// ---------------------------------------------------------------------------
// v2: Queue, CommandBuffer & Encoder batch residency / debug markers (9)
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_queue_new_labeled(aspf_mtl_t dev_h, const char *label, char *err, uint32_t err_cap) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
            return aspf_wrap(q);
        }
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q != nil && sets != NULL && count > 0) {
            aspf_queue_residency_batch(q, sets, count, YES);
        }
    }
}

void aspf_mtl4_queue_remove_residency_batch(aspf_mtl_t q_h, const aspf_mtl_t *sets, uint32_t count) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q != nil && sets != NULL && count > 0) {
            aspf_queue_residency_batch(q, sets, count, NO);
        }
    }
}

void aspf_mtl4_cb_use_residency_batch(aspf_mtl_t cb_h, const aspf_mtl_t *sets, uint32_t count) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb != nil) {
            @autoreleasepool {
                [cb pushDebugGroup:aspf_debug_nsstr(label)];
            }
        }
    }
}

void aspf_mtl4_cb_pop_debug_group(aspf_mtl_t cb_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb != nil) {
            [cb popDebugGroup];
        }
    }
}

void aspf_mtl4_enc_push_debug_group(aspf_mtl_t enc_h, const char *label) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            @autoreleasepool {
                [enc pushDebugGroup:aspf_debug_nsstr(label)];
            }
        }
    }
}

void aspf_mtl4_enc_pop_debug_group(aspf_mtl_t enc_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc popDebugGroup];
        }
    }
}

void aspf_mtl4_enc_insert_debug_signpost(aspf_mtl_t enc_h, const char *label) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandEncoder> enc = (id<MTL4CommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            @autoreleasepool {
                [enc insertDebugSignpost:aspf_debug_nsstr(label)];
            }
        }
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandBuffer> cb = (id<MTL4CommandBuffer>)aspf_unwrap(cb_h);
        if (cb == nil || (color_count > 0 && colors == NULL) || color_count > 8u ||
            (sample_pos_count > 0 && sample_pos_opt == NULL)) {
            aspf_write_err_cstr(err, err_cap, "invalid render pass v2 arguments");
            return 0;
        }
        if (depth_opt != NULL && depth_opt->resolve_filter > 2u) {
            aspf_write_err_cstr(err, err_cap, "invalid depth resolve_filter (> 2)");
            return 0;
        }
        if (stencil_opt != NULL && stencil_opt->resolve_filter > 1u) {
            aspf_write_err_cstr(err, err_cap, "invalid stencil resolve_filter (> 1)");
            return 0;
        }
        uint32_t enc_opts = 0;
        if (rp_opt != NULL) {
            if (rp_opt->encoder_options > 3u || rp_opt->visibility_result_type > 1u) {
                aspf_write_err_cstr(err, err_cap, "invalid render pass v2 encoder_options or visibility_result_type");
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
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
}

void aspf_mtl4_render_enc_set_viewports(aspf_mtl_t enc_h, const aspf_mtl_viewport_t *vps, uint32_t count) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
}

void aspf_mtl4_render_enc_set_scissors(aspf_mtl_t enc_h, const aspf_mtl_scissor_t *rects, uint32_t count) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
}

void aspf_mtl4_render_enc_set_depth_stencil(aspf_mtl_t enc_h, aspf_mtl_t dss_opt_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setDepthStencilState:(id<MTLDepthStencilState>)aspf_unwrap(dss_opt_h)];
        }
    }
}

void aspf_mtl4_render_enc_set_blend_color(aspf_mtl_t enc_h, float r, float g, float b, float a) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setBlendColorRed:r green:g blue:b alpha:a];
        }
    }
}

void aspf_mtl4_render_enc_set_stencil_ref(aspf_mtl_t enc_h, uint32_t ref_val) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setStencilReferenceValue:ref_val];
        }
    }
}

void aspf_mtl4_render_enc_set_stencil_ref_sep(aspf_mtl_t enc_h, uint32_t front_ref, uint32_t back_ref) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setStencilFrontReferenceValue:front_ref backReferenceValue:back_ref];
        }
    }
}

void aspf_mtl4_render_enc_set_triangle_fill_mode(aspf_mtl_t enc_h, uint32_t fill_mode) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil && fill_mode <= 1u) {
            [enc setTriangleFillMode:(MTLTriangleFillMode)(NSUInteger)fill_mode];
        }
    }
}

void aspf_mtl4_render_enc_set_depth_bias(aspf_mtl_t enc_h, float bias, float slope_scale, float clamp) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc setDepthBias:bias slopeScale:slope_scale clamp:clamp];
        }
    }
}

void aspf_mtl4_render_enc_set_depth_clip_mode(aspf_mtl_t enc_h, uint32_t clip_mode) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil && clip_mode <= 1u) {
            [enc setDepthClipMode:(MTLDepthClipMode)(NSUInteger)clip_mode];
        }
    }
}

void aspf_mtl4_render_enc_set_depth_bounds(aspf_mtl_t enc_h, float min_bound, float max_bound) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc == nil || !isfinite(min_bound) || !isfinite(max_bound) ||
            min_bound < 0.0f || max_bound > 1.0f || min_bound > max_bound) {
            return;
        }
        // WARNING: Apple AGX G15 drivers trap on setDepthTestMinBound:maxBound:;
        // callers must gate invocations to non-trapping GPUs/APIs.
        if ([enc respondsToSelector:@selector(setDepthTestMinBound:maxBound:)]) {
            @try {
                [enc setDepthTestMinBound:min_bound maxBound:max_bound];
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
    }
}

void aspf_mtl4_render_enc_set_visibility_mode(aspf_mtl_t enc_h, uint32_t mode, uint64_t offset) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil && mode <= 2u) {
            [enc setVisibilityResultMode:(MTLVisibilityResultMode)(NSUInteger)mode offset:(NSUInteger)offset];
        }
    }
}

void aspf_mtl4_render_enc_draw_instanced(
    aspf_mtl_t enc_h, uint32_t prim_type,
    uint32_t vstart, uint32_t vcount, uint32_t inst_count, uint32_t base_inst
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4RenderCommandEncoder> enc = (id<MTL4RenderCommandEncoder>)aspf_unwrap(enc_h);
        if (enc != nil) {
            [enc drawPrimitives:(MTLPrimitiveType)(NSUInteger)prim_type
                    vertexStart:(NSUInteger)vstart
                    vertexCount:(NSUInteger)vcount
                  instanceCount:(NSUInteger)inst_count
                   baseInstance:(NSUInteger)base_inst];
        }
    }
}

void aspf_mtl4_render_enc_draw_indexed_instanced(
    aspf_mtl_t enc_h, uint32_t prim_type,
    uint32_t idx_count, uint32_t idx_type, uint64_t idx_gpu_addr, uint64_t idx_len,
    uint32_t inst_count, int32_t base_vertex, uint32_t base_inst
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
    }
}

// ---------------------------------------------------------------------------
// v2: ComputeCommandEncoder blit / copy / fill / mipmap / optimize (9)
// ---------------------------------------------------------------------------
int32_t aspf_mtl4_compute_enc_copy_buf(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint64_t src_off,
    aspf_mtl_t dst_h, uint64_t dst_off, uint64_t size
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
        @try {
            [enc copyFromBuffer:src
                   sourceOffset:(NSUInteger)src_off
                       toBuffer:dst
              destinationOffset:(NSUInteger)dst_off
                           size:(NSUInteger)size];
        } @catch (NSException *ex) {
            (void)ex;
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_fill_buf(
    aspf_mtl_t enc_h, aspf_mtl_t buf_h, uint64_t offset, uint64_t len, uint8_t value
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
        if (enc == nil || buf == nil || len == 0 || (offset & 3u) != 0 || (len & 3u) != 0) {
            return -1;
        }
        uint64_t blen = (uint64_t)[buf length];
        if (offset > blen || len > blen - offset) {
            return -1;
        }
        @try {
            [enc fillBuffer:buf range:NSMakeRange((NSUInteger)offset, (NSUInteger)len) value:value];
        } @catch (NSException *ex) {
            (void)ex;
            return -1;
        }
        return 0;
    }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex_to_buf(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint32_t src_slice, uint32_t src_level,
    uint32_t src_x, uint32_t src_y, uint32_t src_z,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst_h, uint64_t dst_off, uint64_t dst_bpr, uint64_t dst_bpi, uint32_t blit_options
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex(
    aspf_mtl_t enc_h,
    aspf_mtl_t src_h, uint32_t src_slice, uint32_t src_level, uint32_t src_x, uint32_t src_y, uint32_t src_z,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst_h, uint32_t dst_slice, uint32_t dst_level, uint32_t dst_x, uint32_t dst_y, uint32_t dst_z
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex_whole(aspf_mtl_t enc_h, aspf_mtl_t src_h, aspf_mtl_t dst_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> src = (id<MTLTexture>)aspf_unwrap(src_h);
        id<MTLTexture> dst = (id<MTLTexture>)aspf_unwrap(dst_h);
        if (enc == nil || src == nil || dst == nil) {
            return -1;
        }
        @try {
            [enc copyFromTexture:src toTexture:dst];
        } @catch (NSException *ex) {
            (void)ex;
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_copy_tex_slices(
    aspf_mtl_t enc_h, aspf_mtl_t src_h, uint32_t src_slice, uint32_t src_level,
    aspf_mtl_t dst_h, uint32_t dst_slice, uint32_t dst_level,
    uint32_t slice_count, uint32_t level_count
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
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
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_gen_mipmaps(aspf_mtl_t enc_h, aspf_mtl_t tex_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (enc == nil || tex == nil || [tex mipmapLevelCount] <= 1) {
            return -1;
        }
        @try {
            [enc generateMipmapsForTexture:tex];
        } @catch (NSException *ex) {
            (void)ex;
            return -1;
        }
        return 0;
    }
    return -1;
}

int32_t aspf_mtl4_compute_enc_optimize_tex_gpu(aspf_mtl_t enc_h, aspf_mtl_t tex_h) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4ComputeCommandEncoder> enc = (id<MTL4ComputeCommandEncoder>)aspf_unwrap(enc_h);
        id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
        if (enc == nil || tex == nil) {
            return -1;
        }
        @try {
            [enc optimizeContentsForGPUAccess:tex];
        } @catch (NSException *ex) {
            (void)ex;
            return -1;
        }
        return 0;
    }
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
