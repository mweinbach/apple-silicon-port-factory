#if !__has_feature(objc_arc)
#error "metal4_bridge.m must be compiled with -fobjc-arc"
#endif

#include "metal4_bridge.h"

#include <TargetConditionals.h>
#include <CoreFoundation/CoreFoundation.h>
#include <Foundation/Foundation.h>
#include <Metal/Metal.h>
#include <MetalFX/MetalFX.h>
#include <QuartzCore/CAMetalLayer.h>
#include <dispatch/dispatch.h>
#include <mach/mach.h>
#include <malloc/malloc.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <stdatomic.h>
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

static void aspf_write_err_cstr(char *err, uint32_t err_cap, const char *msg) {
    if (err == NULL || err_cap == 0) {
        return;
    }
    if (msg == NULL) {
        err[0] = '\0';
        return;
    }
    size_t len = strlen(msg);
    size_t copy = len < (size_t)(err_cap - 1) ? len : (size_t)(err_cap - 1);
    if (copy > 0) {
        memcpy(err, msg, copy);
    }
    err[copy] = '\0';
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
// Pure-C _Atomic uint64_t slot helpers
// ---------------------------------------------------------------------------
uint64_t aspf_mtl_atomic_new(uint64_t initial) {
    _Atomic uint64_t *slot = NULL;
    if (posix_memalign((void **)&slot, _Alignof(_Atomic uint64_t), sizeof(_Atomic uint64_t)) != 0 || slot == NULL) {
        return 0;
    }
    atomic_init(slot, initial);
    return (uint64_t)(uintptr_t)slot;
}

void aspf_mtl_atomic_free(uint64_t addr) {
    if (addr == 0) {
        return;
    }
    free((void *)(uintptr_t)addr);
}

uint64_t aspf_mtl_atomic_load(uint64_t addr) {
    if (addr == 0) {
        return 0;
    }
    return atomic_load_explicit((_Atomic uint64_t *)(uintptr_t)addr, memory_order_acquire);
}

void aspf_mtl_atomic_store(uint64_t addr, uint64_t val) {
    if (addr == 0) {
        return;
    }
    atomic_store_explicit((_Atomic uint64_t *)(uintptr_t)addr, val, memory_order_release);
}

uint64_t aspf_mtl_atomic_fetch_add(uint64_t addr, uint64_t delta) {
    if (addr == 0) {
        return 0;
    }
    return atomic_fetch_add_explicit((_Atomic uint64_t *)(uintptr_t)addr, delta, memory_order_acq_rel);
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
        if (buf != NULL && cap > 0) {
            size_t copy = len < (size_t)(cap - 1) ? len : (size_t)(cap - 1);
            if (copy > 0) {
                memcpy(buf, utf8, copy);
            }
            buf[copy] = '\0';
        }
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

int32_t aspf_mtl_device_is_shader_validation_active(aspf_mtl_t dev_h) {
    const char *env = getenv("MTL_SHADER_VALIDATION");
    if (env != NULL && strcmp(env, "1") == 0) {
        return 1;
    }
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil) {
        return 0;
    }
    @autoreleasepool {
        if (aspf_has_gpu_debug_wrapper(dev)) {
            return 1;
        }
        if (@available(macOS 26.0, iOS 26.0, *)) {
            if ([dev respondsToSelector:@selector(newCommandBuffer)]) {
                id<MTL4CommandBuffer> cb = [dev newCommandBuffer];
                if (cb != nil && aspf_has_gpu_debug_wrapper(cb)) {
                    return 1;
                }
            }
        }
        return 0;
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
        @try {
            MTLResidencySetDescriptor *desc = [MTLResidencySetDescriptor new];
            desc.initialCapacity = (NSUInteger)initial_cap;
            desc.label = aspf_nsstr_opt(label);
            NSError *ns_err = nil;
            id<MTLResidencySet> set = [dev newResidencySetWithDescriptor:desc error:&ns_err];
            if (set == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "newResidencySetWithDescriptor failed");
                return 0;
            }
            return aspf_wrap(set);
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newResidencySetWithDescriptor");
            return 0;
        }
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
    MTL4CommitOptions *opts
) {
    __unsafe_unretained id<MTL4CommandBuffer> stack[64];
    __unsafe_unretained id<MTL4CommandBuffer> *buf = stack;
    if (count > 64) {
        buf = (__unsafe_unretained id<MTL4CommandBuffer> *)calloc((size_t)count, sizeof(id));
        if (buf == NULL) {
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
            return NO;
        }
        buf[valid++] = (id<MTL4CommandBuffer>)obj;
    }
    if (opts != nil) {
        [q commit:buf count:(NSUInteger)valid options:opts];
    } else {
        [q commit:buf count:(NSUInteger)valid];
    }
    if (buf != stack) {
        free((void *)buf);
    }
    return YES;
}

void aspf_mtl4_queue_commit(
    aspf_mtl_t q_h, const aspf_mtl_t *cbs, uint32_t count,
    uint64_t optional_inflight_atomic_addr,
    uint64_t optional_signal_sem
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4CommandQueue> q = (id<MTL4CommandQueue>)aspf_unwrap(q_h);
        if (q == nil || cbs == NULL || count == 0) {
            return;
        }
        @autoreleasepool {
            MTL4CommitOptions *opts = nil;
            if (optional_inflight_atomic_addr != 0 || optional_signal_sem != 0) {
                dispatch_semaphore_t sem = optional_signal_sem != 0
                    ? (dispatch_semaphore_t)aspf_unwrap(optional_signal_sem)
                    : nil;
                opts = [MTL4CommitOptions new];
                [opts addFeedbackHandler:^(id<MTL4CommitFeedback> feedback) {
                    (void)feedback;
                    if (optional_inflight_atomic_addr != 0) {
                        _Atomic uint64_t *cnt = (_Atomic uint64_t *)(uintptr_t)optional_inflight_atomic_addr;
                        atomic_fetch_sub_explicit(cnt, 1, memory_order_acq_rel);
                    }
                    if (sem != nil) {
                        dispatch_semaphore_signal(sem);
                    }
                }];
            }
            (void)aspf_mtl4_commit_impl(q, cbs, count, opts);
        }
    }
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
            __block NSError *fb_err = nil;
            MTL4CommitOptions *opts = [MTL4CommitOptions new];
            [opts addFeedbackHandler:^(id<MTL4CommitFeedback> feedback) {
                fb_err = feedback.error;
                dispatch_semaphore_signal(done);
            }];
            if (!aspf_mtl4_commit_impl(q, cbs, count, opts)) {
                aspf_write_err_cstr(err, err_cap, "null command buffer handle or allocation failure");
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
    dispatch_semaphore_t sem = optional_signal_sem != 0
        ? (dispatch_semaphore_t)aspf_unwrap(optional_signal_sem)
        : nil;
    [ev notifyListener:listener atValue:target block:^(id<MTLSharedEvent> shared_event, uint64_t value) {
        (void)shared_event;
        uint64_t actual = value > target ? value : target;
        if (completed_addr != 0) {
            _Atomic uint64_t *c = (_Atomic uint64_t *)(uintptr_t)completed_addr;
            uint64_t prev = atomic_load_explicit(c, memory_order_relaxed);
            while (prev < actual &&
                   !atomic_compare_exchange_weak_explicit(
                       c, &prev, actual, memory_order_acq_rel, memory_order_relaxed)) {
            }
            if (actual > prev && global_epoch_addr != 0) {
                _Atomic uint64_t *g = (_Atomic uint64_t *)(uintptr_t)global_epoch_addr;
                atomic_fetch_add_explicit(g, 1, memory_order_release);
            }
        }
        if (armed_addr != 0) {
            _Atomic uint64_t *a = (_Atomic uint64_t *)(uintptr_t)armed_addr;
            uint64_t expected = target;
            (void)atomic_compare_exchange_strong_explicit(
                a, &expected, 0, memory_order_release, memory_order_relaxed);
        }
        if (sem != nil) {
            dispatch_semaphore_signal(sem);
        }
    }];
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
            @try {
                MTL4CompilerDescriptor *desc = [MTL4CompilerDescriptor new];
                desc.label = aspf_nsstr_opt(label);
                if (serializer_opt != 0) {
                    desc.pipelineDataSetSerializer = (id<MTL4PipelineDataSetSerializer>)aspf_unwrap(serializer_opt);
                }
                NSError *ns_err = nil;
                id<MTL4Compiler> compiler = [dev newCompilerWithDescriptor:desc error:&ns_err];
                if (compiler == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newCompilerWithDescriptor failed");
                    return 0;
                }
                return aspf_wrap(compiler);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newCompilerWithDescriptor");
                return 0;
            }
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
            @try {
                NSString *ns_path = [NSString stringWithUTF8String:path];
                if (ns_path == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 archive path");
                    return 0;
                }
                NSURL *url = [NSURL fileURLWithPath:ns_path];
                NSError *ns_err = nil;
                id<MTL4Archive> archive = [dev newArchiveWithURL:url error:&ns_err];
                if (archive == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newArchiveWithURL failed");
                    return 0;
                }
                return aspf_wrap(archive);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newArchiveWithURL");
                return 0;
            }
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
            @try {
                MTL4PipelineDataSetSerializerDescriptor *desc = [MTL4PipelineDataSetSerializerDescriptor new];
                desc.configuration = config_flags != 0
                    ? (MTL4PipelineDataSetSerializerConfiguration)(NSUInteger)config_flags
                    : MTL4PipelineDataSetSerializerConfigurationCaptureBinaries;
                id<MTL4PipelineDataSetSerializer> ser = [dev newPipelineDataSetSerializerWithDescriptor:desc];
                if (ser == nil) {
                    aspf_write_err_cstr(err, err_cap, "newPipelineDataSetSerializerWithDescriptor returned nil");
                    return 0;
                }
                return aspf_wrap(ser);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newPipelineDataSetSerializerWithDescriptor");
                return 0;
            }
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
            @try {
                NSString *ns_path = [NSString stringWithUTF8String:path];
                if (ns_path == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 serializer output path");
                    return -1;
                }
                NSURL *url = [NSURL fileURLWithPath:ns_path];
                NSError *ns_err = nil;
                BOOL ok = [ser serializeAsArchiveAndFlushToURL:url error:&ns_err];
                if (!ok) {
                    aspf_write_err_ns(err, err_cap, ns_err, "serializeAsArchiveAndFlushToURL failed");
                    return -1;
                }
                return 0;
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "serializeAsArchiveAndFlushToURL");
                return -1;
            }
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
            @try {
                MTL4LibraryFunctionDescriptor *lf = [MTL4LibraryFunctionDescriptor new];
                lf.library = lib;
                lf.name = aspf_nsstr_opt(fn_name);
                MTL4BinaryFunctionDescriptor *desc = [MTL4BinaryFunctionDescriptor new];
                desc.functionDescriptor = lf;
                desc.name = aspf_cstr_nonempty(out_name) ? aspf_nsstr_opt(out_name) : lf.name;
                desc.options = (MTL4BinaryFunctionOptions)(NSUInteger)options;
                NSError *ns_err = nil;
                id<MTL4BinaryFunction> bfn = nil;
                if (compiler != nil) {
                    MTL4CompilerTaskOptions *task_opts = nil;
                    if (archive != nil) {
                        task_opts = [MTL4CompilerTaskOptions new];
                        task_opts.lookupArchives = @[archive];
                    }
                    bfn = [compiler newBinaryFunctionWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                } else {
                    bfn = [archive newBinaryFunctionWithDescriptor:desc error:&ns_err];
                }
                if (bfn == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newBinaryFunctionWithDescriptor failed");
                    return 0;
                }
                return aspf_wrap(bfn);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newBinaryFunctionWithDescriptor");
                return 0;
            }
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
        @try {
            dispatch_data_t dd = dispatch_data_create(data, (size_t)len, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
            NSError *ns_err = nil;
            id<MTLLibrary> lib = [dev newLibraryWithData:dd error:&ns_err];
            if (lib == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "newLibraryWithData failed");
                return 0;
            }
            return aspf_wrap(lib);
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newLibraryWithData");
            return 0;
        }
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
        @try {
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
            id<MTLLibrary> lib = [dev newLibraryWithSource:source options:opts error:&ns_err];
            if (lib == nil) {
                aspf_write_err_ns(err, err_cap, ns_err, "newLibraryWithSource failed");
                return 0;
            }
            return aspf_wrap(lib);
        } @catch (NSException *ex) {
            aspf_write_err_ex(err, err_cap, ex, "newLibraryWithSource");
            return 0;
        }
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
            @try {
                NSString *source = [[NSString alloc] initWithBytes:src length:(NSUInteger)len encoding:NSUTF8StringEncoding];
                if (source == nil) {
                    aspf_write_err_cstr(err, err_cap, "invalid UTF-8 in MSL source");
                    return 0;
                }
                MTLCompileOptions *opts = aspf_make_compile_options(lang_version, math_mode, round_to_zero, err, err_cap);
                if (opts == nil) {
                    return 0;
                }
                MTL4LibraryDescriptor *desc = [MTL4LibraryDescriptor new];
                desc.source = source;
                desc.options = opts;
                desc.name = aspf_nsstr_opt(name);
                NSError *ns_err = nil;
                id<MTLLibrary> lib = [compiler newLibraryWithDescriptor:desc error:&ns_err];
                if (lib == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "MTL4Compiler newLibraryWithDescriptor failed");
                    return 0;
                }
                return aspf_wrap(lib);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "MTL4Compiler newLibraryWithDescriptor");
                return 0;
            }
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
                @try {
                    MTLCompileOptions *opts = [MTLCompileOptions new];
                    opts.languageVersion = MTLLanguageVersion4_1;
                    NSError *ns_err = nil;
                    id<MTLLibrary> lib = [dev newLibraryWithSource:@"kernel void _pf_m41_probe() {}"
                                                           options:opts
                                                             error:&ns_err];
                    supported = (lib != nil) ? 1 : 0;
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
aspf_mtl_t aspf_mtl_buffer_new(aspf_mtl_t dev_h, uint64_t len, uint32_t options, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || len == 0) {
        return 0;
    }
    @autoreleasepool {
        id<MTLBuffer> buf = [dev newBufferWithLength:(NSUInteger)len options:(MTLResourceOptions)(NSUInteger)options];
        if (buf == nil) {
            return 0;
        }
        NSString *ns_label = aspf_nsstr_opt(label);
        if (ns_label != nil) {
            buf.label = ns_label;
        }
        return aspf_wrap(buf);
    }
}

aspf_mtl_t aspf_mtl_buffer_new_with_bytes(aspf_mtl_t dev_h, const uint8_t *bytes, uint64_t len, uint32_t options, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || bytes == NULL || len == 0) {
        return 0;
    }
    @autoreleasepool {
        id<MTLBuffer> buf = [dev newBufferWithBytes:bytes length:(NSUInteger)len options:(MTLResourceOptions)(NSUInteger)options];
        if (buf == nil) {
            return 0;
        }
        NSString *ns_label = aspf_nsstr_opt(label);
        if (ns_label != nil) {
            buf.label = ns_label;
        }
        return aspf_wrap(buf);
    }
}

uint64_t aspf_mtl_buffer_contents(aspf_mtl_t buf_h) {
    id<MTLBuffer> buf = (id<MTLBuffer>)aspf_unwrap(buf_h);
    if (buf == nil) {
        return 0;
    }
    if (buf.storageMode == MTLStorageModePrivate) {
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
    if (buf == nil || buf.storageMode == MTLStorageModePrivate) {
        return -1;
    }
    uint64_t total = (uint64_t)[buf length];
    if (offset > total || len > total - offset) {
        return -1;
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
    if (buf == nil || buf.storageMode == MTLStorageModePrivate) {
        return -1;
    }
    uint64_t total = (uint64_t)[buf length];
    if (offset > total || len > total - offset) {
        return -1;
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

aspf_mtl_t aspf_mtl_texture_new(aspf_mtl_t dev_h, const aspf_mtl_tex_desc_t *desc, const char *label) {
    id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
    if (dev == nil || desc == NULL || desc->width == 0 || desc->height == 0 || desc->depth == 0) {
        return 0;
    }
    @autoreleasepool {
        @try {
            MTLTextureDescriptor *td = [MTLTextureDescriptor new];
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
            id<MTLTexture> tex = [dev newTextureWithDescriptor:td];
            if (tex == nil) {
                return 0;
            }
            NSString *ns_label = aspf_nsstr_opt(label);
            if (ns_label != nil) {
                tex.label = ns_label;
            }
            return aspf_wrap(tex);
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    }
}

uint64_t aspf_mtl_texture_gpu_resource_id(aspf_mtl_t tex_h) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    return tex != nil ? [tex gpuResourceID]._impl : 0;
}

void aspf_mtl_texture_replace_region(
    aspf_mtl_t tex_h, uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint32_t mip, uint32_t slice, const uint8_t *bytes, uint64_t bpr, uint64_t bpi
) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    if (tex == nil || bytes == NULL || w == 0 || h == 0 || d == 0) {
        return;
    }
    MTLRegion region = MTLRegionMake3D((NSUInteger)x, (NSUInteger)y, (NSUInteger)z,
                                       (NSUInteger)w, (NSUInteger)h, (NSUInteger)d);
    [tex replaceRegion:region
           mipmapLevel:(NSUInteger)mip
                 slice:(NSUInteger)slice
             withBytes:bytes
           bytesPerRow:(NSUInteger)bpr
         bytesPerImage:(NSUInteger)bpi];
}

void aspf_mtl_texture_get_bytes(
    aspf_mtl_t tex_h, uint8_t *dst, uint64_t bpr, uint64_t bpi,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h, uint32_t mip, uint32_t slice
) {
    id<MTLTexture> tex = (id<MTLTexture>)aspf_unwrap(tex_h);
    if (tex == nil || dst == NULL || w == 0 || h == 0) {
        return;
    }
    MTLRegion region = MTLRegionMake2D((NSUInteger)x, (NSUInteger)y, (NSUInteger)w, (NSUInteger)h);
    [tex getBytes:dst
      bytesPerRow:(NSUInteger)bpr
    bytesPerImage:(NSUInteger)bpi
       fromRegion:region
      mipmapLevel:(NSUInteger)mip
            slice:(NSUInteger)slice];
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
    if (tex == nil || level_len == 0 || slice_len == 0) {
        return 0;
    }
    @autoreleasepool {
        NSRange levels = NSMakeRange((NSUInteger)level_loc, (NSUInteger)level_len);
        NSRange slices = NSMakeRange((NSUInteger)slice_loc, (NSUInteger)slice_len);
        MTLTextureSwizzleChannels sw = aspf_unpack_swizzle(swizzle_rgba_packed);
        if (min_lod >= 0.0f) {
            if (@available(macOS 27.0, iOS 27.0, *)) {
                if (!aspf_mtl_supports_tex_view_min_lod() ||
                    ![tex respondsToSelector:@selector(newTextureViewWithDescriptor:)]) {
                    return 0;
                }
                @try {
                    MTLTextureViewDescriptor *vd = [MTLTextureViewDescriptor new];
                    vd.pixelFormat = (MTLPixelFormat)(NSUInteger)pixel_format;
                    vd.textureType = (MTLTextureType)(NSUInteger)tex_type;
                    vd.levelRange = levels;
                    vd.sliceRange = slices;
                    vd.swizzle = sw;
                    vd.minLOD = min_lod;
                    return aspf_wrap([tex newTextureViewWithDescriptor:vd]);
                } @catch (NSException *ex) {
                    (void)ex;
                    return 0;
                }
            }
            return 0;
        }
        @try {
            return aspf_wrap([tex newTextureViewWithPixelFormat:(MTLPixelFormat)(NSUInteger)pixel_format
                                                    textureType:(MTLTextureType)(NSUInteger)tex_type
                                                         levels:levels
                                                         slices:slices
                                                        swizzle:sw]);
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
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
        @try {
            MTLSamplerDescriptor *sd = [MTLSamplerDescriptor new];
            sd.minFilter = (MTLSamplerMinMagFilter)(NSUInteger)desc->min_filter;
            sd.magFilter = (MTLSamplerMinMagFilter)(NSUInteger)desc->mag_filter;
            sd.mipFilter = (MTLSamplerMipFilter)(NSUInteger)desc->mip_filter;
            sd.sAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->s_addr;
            sd.tAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->t_addr;
            sd.rAddressMode = (MTLSamplerAddressMode)(NSUInteger)desc->r_addr;
            sd.supportArgumentBuffers = desc->support_arg_buffers != 0;
            return aspf_wrap([dev newSamplerStateWithDescriptor:sd]);
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    }
}

uint64_t aspf_mtl_sampler_gpu_resource_id(aspf_mtl_t smp_h) {
    id<MTLSamplerState> smp = (id<MTLSamplerState>)aspf_unwrap(smp_h);
    return smp != nil ? [smp gpuResourceID]._impl : 0;
}

aspf_mtl_t aspf_mtl4_arg_table_new(
    aspf_mtl_t dev_h, uint32_t max_bufs, uint32_t max_texs, uint32_t max_smps,
    int32_t init_bindings, char *err, uint32_t err_cap
) {
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTLDevice> dev = (id<MTLDevice>)aspf_unwrap(dev_h);
        if (dev == nil) {
            aspf_write_err_cstr(err, err_cap, "null MTLDevice");
            return 0;
        }
        @autoreleasepool {
            @try {
                MTL4ArgumentTableDescriptor *desc = [MTL4ArgumentTableDescriptor new];
                desc.maxBufferBindCount = (NSUInteger)max_bufs;
                desc.maxTextureBindCount = (NSUInteger)max_texs;
                desc.maxSamplerStateBindCount = (NSUInteger)max_smps;
                desc.initializeBindings = init_bindings != 0;
                NSError *ns_err = nil;
                id<MTL4ArgumentTable> tbl = [dev newArgumentTableWithDescriptor:desc error:&ns_err];
                if (tbl == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newArgumentTableWithDescriptor failed");
                    return 0;
                }
                return aspf_wrap(tbl);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newArgumentTableWithDescriptor");
                return 0;
            }
        }
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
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
    BOOL sv = dev != nil && aspf_mtl_device_is_shader_validation_active((aspf_mtl_t)(uintptr_t)(__bridge const void *)dev) != 0;
    popts.shaderValidation = sv ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
    popts.shaderReflection = MTL4ShaderReflectionNone;
    desc.options = popts;
    desc.label = aspf_nsstr_opt(label);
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> vs_lib = (id<MTLLibrary>)aspf_unwrap(vs_lib_h);
        if ((compiler == nil && archive == nil) || vs_lib == nil || !aspf_cstr_nonempty(vs_name)) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO arguments (need compiler/archive and vertex function)");
            return 0;
        }
        if ((attr_count > 0 && attrs == NULL) ||
            (layout_count > 0 && layouts == NULL) ||
            (color_count > 0 && colors == NULL) ||
            color_count > 8) {
            aspf_write_err_cstr(err, err_cap, "invalid render PSO descriptor array pointer or color count > 8");
            return 0;
        }
        @autoreleasepool {
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return 0;
            }
            @try {
                MTL4RenderPipelineDescriptor *desc = [MTL4RenderPipelineDescriptor new];
                MTL4LibraryFunctionDescriptor *vs_fn = [MTL4LibraryFunctionDescriptor new];
                vs_fn.library = vs_lib;
                vs_fn.name = aspf_nsstr_opt(vs_name);
                desc.vertexFunctionDescriptor = vs_fn;

                if (fs_lib_opt != 0 && aspf_cstr_nonempty(fs_name_opt)) {
                    MTL4LibraryFunctionDescriptor *fs_fn = [MTL4LibraryFunctionDescriptor new];
                    fs_fn.library = (id<MTLLibrary>)aspf_unwrap(fs_lib_opt);
                    fs_fn.name = aspf_nsstr_opt(fs_name_opt);
                    desc.fragmentFunctionDescriptor = fs_fn;
                }

                if (attr_count > 0 || layout_count > 0) {
                    MTLVertexDescriptor *vd = [MTLVertexDescriptor new];
                    for (uint32_t i = 0; i < attr_count; ++i) {
                        MTLVertexAttributeDescriptor *a = vd.attributes[attrs[i].index];
                        a.format = (MTLVertexFormat)(NSUInteger)attrs[i].format;
                        a.offset = (NSUInteger)attrs[i].offset;
                        a.bufferIndex = (NSUInteger)attrs[i].buffer_index;
                    }
                    for (uint32_t i = 0; i < layout_count; ++i) {
                        vd.layouts[layouts[i].buffer_index].stride = (NSUInteger)layouts[i].stride;
                    }
                    desc.vertexDescriptor = vd;
                }

                for (uint32_t i = 0; i < color_count; ++i) {
                    MTL4RenderPipelineColorAttachmentDescriptor *ca = desc.colorAttachments[i];
                    ca.pixelFormat = (MTLPixelFormat)(NSUInteger)colors[i].pixel_format;
                    ca.writeMask = (MTLColorWriteMask)(NSUInteger)colors[i].write_mask;
                    if (colors[i].blend_enable != 0) {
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

                desc.inputPrimitiveTopology = (MTLPrimitiveTopologyClass)(NSUInteger)topology_class;
                desc.rasterSampleCount = (NSUInteger)(sample_count > 0 ? sample_count : 1);
                desc.supportIndirectCommandBuffers = MTL4IndirectCommandBufferSupportStateDisabled;
                desc.alphaToOneState = MTL4AlphaToOneStateDisabled;
                desc.maxVertexAmplificationCount = 1;
                aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : vs_lib.device, label);

                NSError *ns_err = nil;
                id<MTLRenderPipelineState> pso = nil;
                if (compiler != nil) {
                    MTL4CompilerTaskOptions *task_opts = nil;
                    if (archive != nil) {
                        task_opts = [MTL4CompilerTaskOptions new];
                        task_opts.lookupArchives = @[archive];
                    }
                    pso = [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                } else {
                    pso = [archive newRenderPipelineStateWithDescriptor:desc error:&ns_err];
                }
                if (pso == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newRenderPipelineStateWithDescriptor failed");
                    return 0;
                }
                return aspf_wrap(pso);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newRenderPipelineStateWithDescriptor");
                return 0;
            }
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
    if (@available(macOS 26.0, iOS 26.0, *)) {
        id<MTL4Compiler> compiler = (id<MTL4Compiler>)aspf_unwrap(compiler_opt);
        id<MTL4Archive> archive = (id<MTL4Archive>)aspf_unwrap(archive_opt);
        id<MTLLibrary> lib = (id<MTLLibrary>)aspf_unwrap(lib_h);
        if ((compiler == nil && archive == nil) || lib == nil || !aspf_cstr_nonempty(fn_name)) {
            aspf_write_err_cstr(err, err_cap, "invalid compute PSO arguments (need compiler/archive and function)");
            return 0;
        }
        if (persistent_kernel != 0 && forward_progress == 1) {
            aspf_write_err_cstr(err, err_cap, "optimizeForPersistentKernel cannot be combined with forwardProgressUsage=Weak");
            return 0;
        }
        @autoreleasepool {
            if (!aspf_check_compiler_serializer(compiler, serializer_opt, err, err_cap)) {
                return 0;
            }
            @try {
                MTL4ComputePipelineDescriptor *desc = [MTL4ComputePipelineDescriptor new];
                MTL4LibraryFunctionDescriptor *fn = [MTL4LibraryFunctionDescriptor new];
                fn.library = lib;
                fn.name = aspf_nsstr_opt(fn_name);
                desc.computeFunctionDescriptor = fn;
                aspf_apply_pipeline_options(desc, compiler != nil ? compiler.device : lib.device, label);

                if (forward_progress >= 0) {
                    if (@available(macOS 27.0, iOS 27.0, *)) {
                        if (![desc respondsToSelector:@selector(setForwardProgressUsage:)]) {
                            aspf_write_err_cstr(err, err_cap, "setForwardProgressUsage: unavailable on this OS");
                            return 0;
                        }
                        desc.forwardProgressUsage = (MTLForwardProgressUsage)(NSInteger)forward_progress;
                    } else {
                        aspf_write_err_cstr(err, err_cap, "forwardProgressUsage requires macOS 27.0 / iOS 27.0 or later");
                        return 0;
                    }
                }
                if (contention_relief >= 0) {
                    if (@available(macOS 27.0, iOS 27.0, *)) {
                        if (![desc respondsToSelector:@selector(setContentionRelief:)]) {
                            aspf_write_err_cstr(err, err_cap, "setContentionRelief: unavailable on this OS");
                            return 0;
                        }
                        desc.contentionRelief = (MTLContentionRelief)(NSInteger)contention_relief;
                    } else {
                        aspf_write_err_cstr(err, err_cap, "contentionRelief requires macOS 27.0 / iOS 27.0 or later");
                        return 0;
                    }
                }
                if (persistent_kernel != 0) {
                    if (@available(macOS 27.0, iOS 27.0, *)) {
                        if (![desc respondsToSelector:@selector(setOptimizeForPersistentKernel:)]) {
                            aspf_write_err_cstr(err, err_cap, "setOptimizeForPersistentKernel: unavailable on this OS");
                            return 0;
                        }
                        desc.optimizeForPersistentKernel = YES;
                    } else {
                        aspf_write_err_cstr(err, err_cap, "optimizeForPersistentKernel requires macOS 27.0 / iOS 27.0 or later");
                        return 0;
                    }
                }

                NSError *ns_err = nil;
                id<MTLComputePipelineState> pso = nil;
                if (compiler != nil) {
                    MTL4CompilerTaskOptions *task_opts = nil;
                    if (archive != nil) {
                        task_opts = [MTL4CompilerTaskOptions new];
                        task_opts.lookupArchives = @[archive];
                    }
                    pso = [compiler newComputePipelineStateWithDescriptor:desc compilerTaskOptions:task_opts error:&ns_err];
                } else {
                    pso = [archive newComputePipelineStateWithDescriptor:desc error:&ns_err];
                }
                if (pso == nil) {
                    aspf_write_err_ns(err, err_cap, ns_err, "newComputePipelineStateWithDescriptor failed");
                    return 0;
                }
                return aspf_wrap(pso);
            } @catch (NSException *ex) {
                aspf_write_err_ex(err, err_cap, ex, "newComputePipelineStateWithDescriptor");
                return 0;
            }
        }
    }
    aspf_write_err_cstr(err, err_cap, "Metal 4 requires macOS 26.0 / iOS 26.0 or later");
    return 0;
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
        if (cb == nil || (count > 0 && colors == NULL) || count > 8) {
            return 0;
        }
        @autoreleasepool {
            @try {
                MTL4RenderPassDescriptor *pass = [MTL4RenderPassDescriptor new];
                for (uint32_t i = 0; i < count; ++i) {
                    MTLRenderPassColorAttachmentDescriptor *ca = pass.colorAttachments[i];
                    ca.texture = (id<MTLTexture>)aspf_unwrap(colors[i].texture);
                    ca.loadAction = (MTLLoadAction)(NSUInteger)colors[i].load_action;
                    ca.storeAction = (MTLStoreAction)(NSUInteger)colors[i].store_action;
                    ca.level = (NSUInteger)colors[i].level;
                    ca.slice = (NSUInteger)colors[i].slice;
                    ca.clearColor = MTLClearColorMake(colors[i].clear_r, colors[i].clear_g, colors[i].clear_b, colors[i].clear_a);
                }
                return aspf_wrap([cb renderCommandEncoderWithDescriptor:pass]);
            } @catch (NSException *ex) {
                (void)ex;
                return 0;
            }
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
            return aspf_wrap([cb computeCommandEncoder]);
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
    if (layer == nil) {
        return -1;
    }
    @autoreleasepool {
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
            } else if (max_drawables != 0) {
                return -1;
            }
#if TARGET_OS_OSX
            if (display_sync >= 0) {
                layer.displaySyncEnabled = display_sync != 0;
            }
#else
            (void)display_sync;
#endif
            return 0;
        } @catch (NSException *ex) {
            (void)ex;
            return -1;
        }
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
        if ([layer respondsToSelector:@selector(residencySet)]) {
            return aspf_wrap(layer.residencySet);
        }
    }
    return 0;
}

aspf_mtl_t aspf_mtl_drawable_texture(aspf_mtl_t drawable_h) {
    id<CAMetalDrawable> drawable = (id<CAMetalDrawable>)aspf_unwrap(drawable_h);
    if (drawable == nil) {
        return 0;
    }
    return aspf_wrap([drawable texture]);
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
        MTLCaptureDescriptor *desc = [MTLCaptureDescriptor new];
        desc.captureObject = dev;
        desc.destination = MTLCaptureDestinationGPUTraceDocument;
        desc.outputURL = [NSURL fileURLWithPath:ns_path];
        NSError *ns_err = nil;
        if (![mgr startCaptureWithDescriptor:desc error:&ns_err]) {
            aspf_write_err_ns(err, err_cap, ns_err, "startCaptureWithDescriptor failed");
            return -1;
        }
        return 0;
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
            @try {
                MTLFXSpatialScalerDescriptor *desc = [MTLFXSpatialScalerDescriptor new];
                if (![desc respondsToSelector:@selector(newSpatialScalerWithDevice:compiler:)]) {
                    return 0;
                }
                desc.inputWidth = (NSUInteger)in_w;
                desc.inputHeight = (NSUInteger)in_h;
                desc.outputWidth = (NSUInteger)out_w;
                desc.outputHeight = (NSUInteger)out_h;
                desc.colorTextureFormat = (MTLPixelFormat)(NSUInteger)color_fmt;
                desc.outputTextureFormat = (MTLPixelFormat)(NSUInteger)out_fmt;
                desc.colorProcessingMode = (MTLFXSpatialScalerColorProcessingMode)(NSInteger)color_mode;
                return aspf_wrap([desc newSpatialScalerWithDevice:dev compiler:compiler]);
            } @catch (NSException *ex) {
                (void)ex;
                return 0;
            }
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
        scaler.colorTexture = color_tex;
        scaler.outputTexture = out_tex;
        scaler.inputContentWidth = (NSUInteger)content_w;
        scaler.inputContentHeight = (NSUInteger)content_h;
        scaler.fence = (id<MTLFence>)aspf_unwrap(fence_opt_h);
        [scaler encodeToCommandBuffer:cb];
    }
}
