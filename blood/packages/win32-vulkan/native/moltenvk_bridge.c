/* SPDX-License-Identifier: MIT OR Apache-2.0
 * Optional POSIX dlopen shim and ABI forwarder for external Vulkan ICDs
 * (MoltenVK). Disabled by default; native vulkan-metal stays the default.
 * Zero Metal or Cocoa imports; Apple libobjc message dispatch is used only to
 * inspect/restore CAMetalLayer.drawableSize after swapchain recreation.
 */
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif

#include "moltenvk_bridge.h"

#include <dlfcn.h>
#include <limits.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#if defined(__APPLE__)
#include <CoreGraphics/CGGeometry.h>
#include <math.h>
#include <objc/message.h>
#include <objc/runtime.h>
#endif

#define ASPF_MVK_MAX_SLOTS 16u
#define ASPF_MVK_MAX_PATH  4096u
#define ASPF_MVK_MAX_SYM   256u
#define ASPF_MVK_MAX_EXTS  16384u
#define ASPF_MVK_SLOT_MASK 0x00FFFFFFu

#define ASPF_VK_SUCCESS                      0
#define ASPF_VK_INCOMPLETE                   5
#define ASPF_VK_ERROR_OUT_OF_HOST_MEMORY    -1
#define ASPF_VK_ERROR_INITIALIZATION_FAILED -3

typedef void (*aspf_vk_void_fn_t)(void);
typedef aspf_vk_void_fn_t (*aspf_vk_gipa_t)(uint64_t, const char *);
typedef aspf_vk_void_fn_t (*aspf_vk_gdpa_t)(uint64_t, const char *);

typedef struct aspf_vk_ext_prop {
    char name[256];
    uint32_t spec_version;
} aspf_vk_ext_prop_t;
_Static_assert(sizeof(aspf_vk_ext_prop_t) == 260u, "VkExtensionProperties size");

typedef struct aspf_vk_instance_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
    const void *p_app_info;
    uint32_t enabled_layer_count;
    uint32_t pad2;
    const char *const *pp_enabled_layer_names;
    uint32_t enabled_extension_count;
    uint32_t pad3;
    const char *const *pp_enabled_extension_names;
} aspf_vk_instance_ci_t;
_Static_assert(sizeof(aspf_vk_instance_ci_t) == 64u, "VkInstanceCreateInfo size");

typedef struct aspf_vk_device_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t queue_create_info_count;
    const void *p_queue_create_infos;
    uint32_t enabled_layer_count;
    uint32_t pad3;
    const char *const *pp_enabled_layer_names;
    uint32_t enabled_extension_count;
    uint32_t pad4;
    const char *const *pp_enabled_extension_names;
    const void *p_enabled_features;
} aspf_vk_device_ci_t;
_Static_assert(sizeof(aspf_vk_device_ci_t) == 72u, "VkDeviceCreateInfo size");
_Static_assert(offsetof(aspf_vk_device_ci_t, queue_create_info_count) == 20u, "VkDeviceCreateInfo queueCount");
_Static_assert(offsetof(aspf_vk_device_ci_t, enabled_extension_count) == 48u, "VkDeviceCreateInfo extCount");
_Static_assert(offsetof(aspf_vk_device_ci_t, pp_enabled_extension_names) == 56u, "VkDeviceCreateInfo ppExts");
_Static_assert(offsetof(aspf_vk_device_ci_t, p_enabled_features) == 64u, "VkDeviceCreateInfo pFeatures");

typedef struct aspf_vk_metal_surface_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
    const void *p_layer;
} aspf_vk_metal_surface_ci_t;
_Static_assert(sizeof(aspf_vk_metal_surface_ci_t) == 32u, "VkMetalSurfaceCreateInfoEXT size");
_Static_assert(offsetof(aspf_vk_metal_surface_ci_t, p_layer) == 24u, "VkMetalSurfaceCreateInfoEXT pLayer");

/* Matches PFShaderV1 in crates/win32-rt/src/misc/vulkan_1/shaders/driver.rs. */
typedef struct aspf_pf_shader_v1 {
    const uint32_t *words;
    size_t count;
    const char *entry;
    const uint32_t (*bindings)[5];
    size_t binding_count;
    uint32_t stage;
    uint32_t attribute_mask;
    uint32_t sizes_buffer;
    uint32_t flip_y;
    uint32_t argument_buffers;
} aspf_pf_shader_v1_t;
_Static_assert(sizeof(aspf_pf_shader_v1_t) == 64u, "PFShaderV1 size");

typedef struct aspf_mvk_slot {
    void *dl_handle;
    aspf_vk_gipa_t gipa;
    aspf_vk_gdpa_t gdpa;
    uint32_t generation;
    bool live;
} aspf_mvk_slot_t;

static pthread_mutex_t g_mvk_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_mvk_slot_t g_mvk_slots[ASPF_MVK_MAX_SLOTS];

static void write_err(const char *msg, uint8_t *buf, uint64_t cap, uint64_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (msg == NULL || buf == NULL || cap == 0u) {
        return;
    }
    size_t n = strlen(msg);
    if ((uint64_t)n > cap) {
        n = (size_t)cap;
    }
    memcpy(buf, msg, n);
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
}

static bool copy_cstr(const uint8_t *src, uint64_t len, char *dst, size_t dst_cap) {
    if (src == NULL || len == 0u || len >= (uint64_t)dst_cap) {
        return false;
    }
    if (memchr(src, 0, (size_t)len) != NULL) {
        return false;
    }
    memcpy(dst, src, (size_t)len);
    dst[len] = '\0';
    return true;
}

static uint64_t encode_handle(uint32_t idx, uint32_t gen) {
    return (((uint64_t)gen) << 24) | ((uint64_t)(idx + 1u));
}

static bool decode_handle(uint64_t raw, uint32_t *out_idx, uint32_t *out_gen) {
    uint32_t low = (uint32_t)(raw & (uint64_t)ASPF_MVK_SLOT_MASK);
    uint32_t gen = (uint32_t)(raw >> 24);
    if (low == 0u || gen == 0u) {
        return false;
    }
    uint32_t idx = low - 1u;
    if (idx >= ASPF_MVK_MAX_SLOTS) {
        return false;
    }
    *out_idx = idx;
    *out_gen = gen;
    return true;
}

static bool lookup_owned_symbol(uint64_t raw_handle, const char *sym_name, void **out_sym) {
    *out_sym = NULL;
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen)) {
        return false;
    }
    void *sym = NULL;
    aspf_vk_gipa_t gipa = NULL;
    pthread_mutex_lock(&g_mvk_mu);
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        gipa = g_mvk_slots[idx].gipa;
        sym = dlsym(g_mvk_slots[idx].dl_handle, sym_name);
    }
    pthread_mutex_unlock(&g_mvk_mu);
    if (sym == NULL || gipa == NULL) {
        return false;
    }
    void *gipa_ptr = NULL;
    memcpy(&gipa_ptr, &gipa, sizeof(gipa_ptr));
    if (aspf_mvk_same_image((uint64_t)(uintptr_t)sym, (uint64_t)(uintptr_t)gipa_ptr) == 0) {
        return false;
    }
    *out_sym = sym;
    return true;
}

static bool build_ext_ptrs(
    const uint8_t *exts_buf,
    uint64_t exts_len,
    uint32_t ext_count,
    const char ***out_ptrs) {
    *out_ptrs = NULL;
    if (ext_count == 0u) {
        return true;
    }
    if (ext_count > ASPF_MVK_MAX_EXTS || exts_buf == NULL || exts_len == 0u) {
        return false;
    }
    const char **ptrs = (const char **)malloc((size_t)ext_count * sizeof(const char *));
    if (ptrs == NULL) {
        return false;
    }
    uint64_t pos = 0u;
    for (uint32_t i = 0u; i < ext_count; i++) {
        if (pos >= exts_len) {
            free((void *)ptrs);
            return false;
        }
        const uint8_t *nul = (const uint8_t *)memchr(exts_buf + pos, 0, (size_t)(exts_len - pos));
        if (nul == NULL) {
            free((void *)ptrs);
            return false;
        }
        ptrs[i] = (const char *)(exts_buf + pos);
        pos = (uint64_t)(nul - exts_buf) + 1u;
    }
    *out_ptrs = ptrs;
    return true;
}

static bool ext_name_eq(const aspf_vk_ext_prop_t *p, const char *target) {
    return strncmp(p->name, target, sizeof(p->name)) == 0;
}

static bool parse_u32_token(const char *s, const char **end_out, uint32_t *val_out) {
    if (s == NULL || *s < '0' || *s > '9') {
        return false;
    }
    uint32_t v = 0u;
    while (*s >= '0' && *s <= '9') {
        uint32_t d = (uint32_t)(*s - '0');
        if (v > (UINT32_MAX - d) / 10u) {
            return false;
        }
        v = v * 10u + d;
        s++;
    }
    *end_out = s;
    *val_out = v;
    return true;
}

uint64_t aspf_mvk_dlopen(
    const uint8_t *path_bytes,
    uint64_t path_len,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len) {
    char cpath[ASPF_MVK_MAX_PATH];
    if (!copy_cstr(path_bytes, path_len, cpath, sizeof(cpath))) {
        write_err("invalid Vulkan ICD path", err_buf, err_cap, out_err_len);
        return 0u;
    }
    void *h = dlopen(cpath, RTLD_NOW | RTLD_LOCAL);
    if (h == NULL) {
        const char *e = dlerror();
        write_err(e != NULL ? e : "dlopen failed", err_buf, err_cap, out_err_len);
        return 0u;
    }
    void *raw_gipa = dlsym(h, "vkGetInstanceProcAddr");
    void *raw_gdpa = dlsym(h, "vkGetDeviceProcAddr");
    if (raw_gipa == NULL) {
        dlclose(h);
        write_err("missing vkGetInstanceProcAddr symbol", err_buf, err_cap, out_err_len);
        return 0u;
    }
    aspf_vk_gipa_t gipa = NULL;
    aspf_vk_gdpa_t gdpa = NULL;
    memcpy(&gipa, &raw_gipa, sizeof(gipa));
    memcpy(&gdpa, &raw_gdpa, sizeof(gdpa));

    pthread_mutex_lock(&g_mvk_mu);
    uint64_t handle = 0u;
    for (uint32_t i = 0u; i < ASPF_MVK_MAX_SLOTS; i++) {
        if (!g_mvk_slots[i].live) {
            uint32_t gen = g_mvk_slots[i].generation + 1u;
            if (gen == 0u) {
                gen = 1u;
            }
            g_mvk_slots[i].dl_handle = h;
            g_mvk_slots[i].gipa = gipa;
            g_mvk_slots[i].gdpa = gdpa;
            g_mvk_slots[i].generation = gen;
            g_mvk_slots[i].live = true;
            handle = encode_handle(i, gen);
            break;
        }
    }
    pthread_mutex_unlock(&g_mvk_mu);

    if (handle == 0u) {
        dlclose(h);
        write_err("too many open Vulkan ICD handles", err_buf, err_cap, out_err_len);
        return 0u;
    }
    if (out_err_len != NULL) {
        *out_err_len = 0u;
    }
    return handle;
}

int32_t aspf_mvk_dlclose(uint64_t raw_handle) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen)) {
        return -1;
    }
    void *h = NULL;
    pthread_mutex_lock(&g_mvk_mu);
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        h = g_mvk_slots[idx].dl_handle;
        g_mvk_slots[idx].dl_handle = NULL;
        g_mvk_slots[idx].gipa = NULL;
        g_mvk_slots[idx].gdpa = NULL;
        g_mvk_slots[idx].live = false;
    }
    pthread_mutex_unlock(&g_mvk_mu);
    if (h == NULL) {
        return -1;
    }
    return dlclose(h) == 0 ? 0 : -1;
}

uint64_t aspf_mvk_dlsym(
    uint64_t raw_handle,
    const uint8_t *name_bytes,
    uint64_t name_len) {
    char cname[ASPF_MVK_MAX_SYM];
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen) || !copy_cstr(name_bytes, name_len, cname, sizeof(cname))) {
        return 0u;
    }
    pthread_mutex_lock(&g_mvk_mu);
    void *sym = NULL;
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        sym = dlsym(g_mvk_slots[idx].dl_handle, cname);
    }
    pthread_mutex_unlock(&g_mvk_mu);
    return (uint64_t)(uintptr_t)sym;
}

uint64_t aspf_mvk_get_instance_proc_addr(
    uint64_t raw_handle,
    uint64_t instance,
    const uint8_t *name_bytes,
    uint64_t name_len) {
    char cname[ASPF_MVK_MAX_SYM];
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen) || !copy_cstr(name_bytes, name_len, cname, sizeof(cname))) {
        return 0u;
    }
    pthread_mutex_lock(&g_mvk_mu);
    aspf_vk_gipa_t gipa = NULL;
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        gipa = g_mvk_slots[idx].gipa;
    }
    pthread_mutex_unlock(&g_mvk_mu);
    if (gipa == NULL) {
        return 0u;
    }
    aspf_vk_void_fn_t fn = gipa(instance, cname);
    uint64_t bits = 0u;
    memcpy(&bits, &fn, sizeof(bits));
    return bits;
}

uint64_t aspf_mvk_get_device_proc_addr(
    uint64_t raw_handle,
    uint64_t device,
    const uint8_t *name_bytes,
    uint64_t name_len) {
    char cname[ASPF_MVK_MAX_SYM];
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen) || !copy_cstr(name_bytes, name_len, cname, sizeof(cname))) {
        return 0u;
    }
    pthread_mutex_lock(&g_mvk_mu);
    aspf_vk_gdpa_t gdpa = NULL;
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        gdpa = g_mvk_slots[idx].gdpa;
    }
    pthread_mutex_unlock(&g_mvk_mu);
    if (gdpa == NULL) {
        return 0u;
    }
    aspf_vk_void_fn_t fn = gdpa(device, cname);
    uint64_t bits = 0u;
    memcpy(&bits, &fn, sizeof(bits));
    return bits;
}

uint64_t aspf_mvk_call_gdpa_fn(
    uint64_t gdpa_fn_ptr,
    uint64_t device,
    const uint8_t *name_bytes,
    uint64_t name_len) {
    char cname[ASPF_MVK_MAX_SYM];
    if (gdpa_fn_ptr == 0u || !copy_cstr(name_bytes, name_len, cname, sizeof(cname))) {
        return 0u;
    }
    void *raw = (void *)(uintptr_t)gdpa_fn_ptr;
    aspf_vk_gdpa_t gdpa = NULL;
    memcpy(&gdpa, &raw, sizeof(gdpa));
    aspf_vk_void_fn_t fn = gdpa(device, cname);
    uint64_t bits = 0u;
    memcpy(&bits, &fn, sizeof(bits));
    return bits;
}

uint64_t aspf_mvk_call_u64(
    uint64_t fn_ptr,
    uint32_t argc,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7) {
    if (fn_ptr == 0u) {
        return 0u;
    }
    void *raw = (void *)(uintptr_t)fn_ptr;
    switch (argc) {
        case 0u: { uint64_t (*f)(void) = NULL; memcpy(&f, &raw, sizeof(f)); return f(); }
        case 1u: { uint64_t (*f)(uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0); }
        case 2u: { uint64_t (*f)(uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1); }
        case 3u: { uint64_t (*f)(uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1, a2); }
        case 4u: { uint64_t (*f)(uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1, a2, a3); }
        case 5u: { uint64_t (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1, a2, a3, a4); }
        case 6u: { uint64_t (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1, a2, a3, a4, a5); }
        case 7u: { uint64_t (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1, a2, a3, a4, a5, a6); }
        case 8u: { uint64_t (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); return f(a0, a1, a2, a3, a4, a5, a6, a7); }
        default: return 0u;
    }
}

void aspf_mvk_call_void(
    uint64_t fn_ptr,
    uint32_t argc,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7) {
    if (fn_ptr == 0u) {
        return;
    }
    void *raw = (void *)(uintptr_t)fn_ptr;
    switch (argc) {
        case 0u: { void (*f)(void) = NULL; memcpy(&f, &raw, sizeof(f)); f(); break; }
        case 1u: { void (*f)(uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0); break; }
        case 2u: { void (*f)(uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1); break; }
        case 3u: { void (*f)(uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1, a2); break; }
        case 4u: { void (*f)(uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1, a2, a3); break; }
        case 5u: { void (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1, a2, a3, a4); break; }
        case 6u: { void (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1, a2, a3, a4, a5); break; }
        case 7u: { void (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1, a2, a3, a4, a5, a6); break; }
        case 8u: { void (*f)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t) = NULL; memcpy(&f, &raw, sizeof(f)); f(a0, a1, a2, a3, a4, a5, a6, a7); break; }
        default: break;
    }
}

void aspf_mvk_call_cmd_f32(
    uint64_t fn_ptr,
    uint64_t cmd_buf,
    uint32_t n_floats,
    uint32_t f0_bits,
    uint32_t f1_bits,
    uint32_t f2_bits) {
    if (fn_ptr == 0u) {
        return;
    }
    float f0 = 0.0f;
    float f1 = 0.0f;
    float f2 = 0.0f;
    memcpy(&f0, &f0_bits, sizeof(f0));
    memcpy(&f1, &f1_bits, sizeof(f1));
    memcpy(&f2, &f2_bits, sizeof(f2));
    void *raw = (void *)(uintptr_t)fn_ptr;
    if (n_floats == 1u) {
        void (*f)(uint64_t, float) = NULL;
        memcpy(&f, &raw, sizeof(f));
        f(cmd_buf, f0);
    } else if (n_floats == 2u) {
        void (*f)(uint64_t, float, float) = NULL;
        memcpy(&f, &raw, sizeof(f));
        f(cmd_buf, f0, f1);
    } else if (n_floats == 3u) {
        void (*f)(uint64_t, float, float, float) = NULL;
        memcpy(&f, &raw, sizeof(f));
        f(cmd_buf, f0, f1, f2);
    }
}

void aspf_mvk_call_pipeline_barrier(
    uint64_t fn_ptr,
    uint64_t cmd_buf,
    uint32_t src_stage_mask,
    uint32_t dst_stage_mask,
    uint32_t dependency_flags,
    uint32_t memory_barrier_count,
    uint64_t p_memory_barriers,
    uint32_t buffer_memory_barrier_count,
    uint64_t p_buffer_memory_barriers,
    uint32_t image_memory_barrier_count,
    uint64_t p_image_memory_barriers) {
    if (fn_ptr == 0u) {
        return;
    }
    typedef void (*pfn_t)(
        uint64_t, uint32_t, uint32_t, uint32_t,
        uint32_t, uint64_t, uint32_t, uint64_t, uint32_t, uint64_t);
    void *raw = (void *)(uintptr_t)fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    f(cmd_buf, src_stage_mask, dst_stage_mask, dependency_flags,
      memory_barrier_count, p_memory_barriers,
      buffer_memory_barrier_count, p_buffer_memory_barriers,
      image_memory_barrier_count, p_image_memory_barriers);
}

void aspf_mvk_call_wait_events(
    uint64_t fn_ptr,
    uint64_t cmd_buf,
    uint32_t event_count,
    uint64_t p_events,
    uint32_t src_stage_mask,
    uint32_t dst_stage_mask,
    uint32_t memory_barrier_count,
    uint64_t p_memory_barriers,
    uint32_t buffer_memory_barrier_count,
    uint64_t p_buffer_memory_barriers,
    uint32_t image_memory_barrier_count,
    uint64_t p_image_memory_barriers) {
    if (fn_ptr == 0u) {
        return;
    }
    typedef void (*pfn_t)(
        uint64_t, uint32_t, uint64_t, uint32_t, uint32_t,
        uint32_t, uint64_t, uint32_t, uint64_t, uint32_t, uint64_t);
    void *raw = (void *)(uintptr_t)fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    f(cmd_buf, event_count, p_events, src_stage_mask, dst_stage_mask,
      memory_barrier_count, p_memory_barriers,
      buffer_memory_barrier_count, p_buffer_memory_barriers,
      image_memory_barrier_count, p_image_memory_barriers);
}

static int32_t fetch_all_inst_exts(
    uint64_t enum_fn_ptr,
    const char *layer_name,
    aspf_vk_ext_prop_t **out_props,
    uint32_t *out_count) {
    *out_props = NULL;
    *out_count = 0u;
    if (enum_fn_ptr == 0u) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    typedef int32_t (*pfn_t)(const char *, uint32_t *, aspf_vk_ext_prop_t *);
    void *raw = (void *)(uintptr_t)enum_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    uint32_t count = 0u;
    int32_t rc = f(layer_name, &count, NULL);
    if (rc < 0) {
        return rc;
    }
    if (count == 0u) {
        return ASPF_VK_SUCCESS;
    }
    if (count > ASPF_MVK_MAX_EXTS) {
        count = ASPF_MVK_MAX_EXTS;
    }
    aspf_vk_ext_prop_t *props = (aspf_vk_ext_prop_t *)malloc((size_t)(count + 1u) * sizeof(aspf_vk_ext_prop_t));
    if (props == NULL) {
        return ASPF_VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    rc = f(layer_name, &count, props);
    if (rc < 0) {
        free(props);
        return rc;
    }
    *out_props = props;
    *out_count = count;
    return ASPF_VK_SUCCESS;
}

int32_t aspf_mvk_probe_instance_caps(
    uint64_t enum_fn_ptr,
    uint32_t *out_metal_surface,
    uint32_t *out_macos_surface,
    uint32_t *out_portability_enum) {
    if (out_metal_surface != NULL) { *out_metal_surface = 0u; }
    if (out_macos_surface != NULL) { *out_macos_surface = 0u; }
    if (out_portability_enum != NULL) { *out_portability_enum = 0u; }
    aspf_vk_ext_prop_t *props = NULL;
    uint32_t count = 0u;
    int32_t rc = fetch_all_inst_exts(enum_fn_ptr, NULL, &props, &count);
    if (rc < 0) {
        return rc;
    }
    for (uint32_t i = 0u; i < count; i++) {
        if (ext_name_eq(&props[i], "VK_EXT_metal_surface") && out_metal_surface != NULL) {
            *out_metal_surface = 1u;
        } else if (ext_name_eq(&props[i], "VK_MVK_macos_surface") && out_macos_surface != NULL) {
            *out_macos_surface = 1u;
        } else if (ext_name_eq(&props[i], "VK_KHR_portability_enumeration") && out_portability_enum != NULL) {
            *out_portability_enum = 1u;
        }
    }
    free(props);
    return ASPF_VK_SUCCESS;
}

int32_t aspf_mvk_enum_inst_exts_win32(
    uint64_t enum_fn_ptr,
    uint64_t layer_name_va,
    uint64_t count_va,
    uint64_t props_va) {
    if (count_va == 0u || enum_fn_ptr == 0u) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    const char *layer_name = layer_name_va != 0u ? (const char *)(uintptr_t)layer_name_va : NULL;
    aspf_vk_ext_prop_t *props = NULL;
    uint32_t count = 0u;
    int32_t rc = fetch_all_inst_exts(enum_fn_ptr, layer_name, &props, &count);
    if (rc < 0) {
        return rc;
    }
    if (layer_name == NULL && props != NULL) {
        bool has_metal = false;
        bool has_win32 = false;
        for (uint32_t i = 0u; i < count; i++) {
            if (ext_name_eq(&props[i], "VK_EXT_metal_surface") || ext_name_eq(&props[i], "VK_MVK_macos_surface")) {
                has_metal = true;
            } else if (ext_name_eq(&props[i], "VK_KHR_win32_surface")) {
                has_win32 = true;
            }
        }
        if (has_metal && !has_win32) {
            memset(&props[count], 0, sizeof(props[count]));
            memcpy(props[count].name, "VK_KHR_win32_surface", 21u);
            props[count].spec_version = 6u;
            count += 1u;
        }
    }
    if (props_va == 0u) {
        memcpy((void *)(uintptr_t)count_va, &count, sizeof(count));
        free(props);
        return ASPF_VK_SUCCESS;
    }
    uint32_t cap = 0u;
    memcpy(&cap, (const void *)(uintptr_t)count_va, sizeof(cap));
    uint32_t to_copy = cap < count ? cap : count;
    if (to_copy > 0u && props != NULL) {
        memcpy((void *)(uintptr_t)props_va, props, (size_t)to_copy * sizeof(aspf_vk_ext_prop_t));
    }
    memcpy((void *)(uintptr_t)count_va, &to_copy, sizeof(to_copy));
    free(props);
    return to_copy < count ? ASPF_VK_INCOMPLETE : ASPF_VK_SUCCESS;
}

int32_t aspf_mvk_has_device_ext(
    uint64_t enum_fn_ptr,
    uint64_t phys_dev,
    const uint8_t *name_bytes,
    uint64_t name_len) {
    char cname[ASPF_MVK_MAX_SYM];
    if (enum_fn_ptr == 0u || phys_dev == 0u || !copy_cstr(name_bytes, name_len, cname, sizeof(cname))) {
        return 0;
    }
    typedef int32_t (*pfn_t)(uint64_t, const char *, uint32_t *, aspf_vk_ext_prop_t *);
    void *raw = (void *)(uintptr_t)enum_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    uint32_t count = 0u;
    if (f(phys_dev, NULL, &count, NULL) < 0 || count == 0u) {
        return 0;
    }
    if (count > ASPF_MVK_MAX_EXTS) {
        count = ASPF_MVK_MAX_EXTS;
    }
    aspf_vk_ext_prop_t *props = (aspf_vk_ext_prop_t *)malloc((size_t)count * sizeof(aspf_vk_ext_prop_t));
    if (props == NULL) {
        return 0;
    }
    int32_t found = 0;
    if (f(phys_dev, NULL, &count, props) >= 0) {
        for (uint32_t i = 0u; i < count; i++) {
            if (ext_name_eq(&props[i], cname)) {
                found = 1;
                break;
            }
        }
    }
    free(props);
    return found;
}

int32_t aspf_mvk_create_instance(
    uint64_t create_fn_ptr,
    uint64_t guest_ci_va,
    uint32_t new_flags,
    const uint8_t *exts_buf,
    uint64_t exts_len,
    uint32_t ext_count,
    uint64_t *out_instance) {
    if (out_instance != NULL) {
        *out_instance = 0u;
    }
    if (create_fn_ptr == 0u || guest_ci_va == 0u || out_instance == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    const char **ptrs = NULL;
    if (!build_ext_ptrs(exts_buf, exts_len, ext_count, &ptrs)) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    aspf_vk_instance_ci_t ci;
    memcpy(&ci, (const void *)(uintptr_t)guest_ci_va, sizeof(ci));
    ci.flags = new_flags;
    ci.enabled_extension_count = ext_count;
    ci.pp_enabled_extension_names = ptrs;
    typedef int32_t (*pfn_t)(const aspf_vk_instance_ci_t *, const void *, uint64_t *);
    void *raw = (void *)(uintptr_t)create_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    uint64_t inst = 0u;
    int32_t rc = f(&ci, NULL, &inst);
    *out_instance = inst;
    free((void *)ptrs);
    return rc;
}

int32_t aspf_mvk_create_device(
    uint64_t create_fn_ptr,
    uint64_t phys_dev,
    uint64_t guest_ci_va,
    const uint8_t *exts_buf,
    uint64_t exts_len,
    uint32_t ext_count,
    uint64_t *out_device) {
    if (out_device != NULL) {
        *out_device = 0u;
    }
    if (create_fn_ptr == 0u || phys_dev == 0u || guest_ci_va == 0u || out_device == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    const char **ptrs = NULL;
    if (!build_ext_ptrs(exts_buf, exts_len, ext_count, &ptrs)) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    aspf_vk_device_ci_t ci;
    memcpy(&ci, (const void *)(uintptr_t)guest_ci_va, sizeof(ci));
    ci.enabled_extension_count = ext_count;
    ci.pp_enabled_extension_names = ptrs;
    typedef int32_t (*pfn_t)(uint64_t, const aspf_vk_device_ci_t *, const void *, uint64_t *);
    void *raw = (void *)(uintptr_t)create_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    uint64_t dev = 0u;
    int32_t rc = f(phys_dev, &ci, NULL, &dev);
    *out_device = dev;
    free((void *)ptrs);
    return rc;
}

int32_t aspf_mvk_create_metal_surface(
    uint64_t create_fn_ptr,
    uint64_t instance,
    uint32_t stype,
    uint64_t layer_ptr,
    uint64_t *out_surface) {
    if (out_surface != NULL) {
        *out_surface = 0u;
    }
    if (create_fn_ptr == 0u || instance == 0u || layer_ptr == 0u || out_surface == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    aspf_vk_metal_surface_ci_t ci;
    memset(&ci, 0, sizeof(ci));
    ci.s_type = stype;
    ci.p_layer = (const void *)(uintptr_t)layer_ptr;
    typedef int32_t (*pfn_t)(uint64_t, const aspf_vk_metal_surface_ci_t *, const void *, uint64_t *);
    void *raw = (void *)(uintptr_t)create_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    uint64_t surf = 0u;
    int32_t rc = f(instance, &ci, NULL, &surf);
    *out_surface = surf;
    return rc;
}

int32_t aspf_mvk_same_image(uint64_t addr_a, uint64_t addr_b) {
    if (addr_a == 0u || addr_b == 0u) {
        return 0;
    }
    Dl_info ia;
    Dl_info ib;
    memset(&ia, 0, sizeof(ia));
    memset(&ib, 0, sizeof(ib));
    if (dladdr((const void *)(uintptr_t)addr_a, &ia) == 0) {
        return 0;
    }
    if (dladdr((const void *)(uintptr_t)addr_b, &ib) == 0) {
        return 0;
    }
    return ia.dli_fbase == ib.dli_fbase ? 1 : 0;
}

int32_t aspf_mvk_query_driver_abi(
    uint64_t raw_handle,
    uint32_t *out_major,
    uint32_t *out_minor,
    uint32_t *out_patch,
    uint32_t *out_metadata_version,
    uint32_t *out_flip_y,
    uint32_t *out_argument_buffers) {
    if (out_major != NULL) { *out_major = 0u; }
    if (out_minor != NULL) { *out_minor = 0u; }
    if (out_patch != NULL) { *out_patch = 0u; }
    if (out_metadata_version != NULL) { *out_metadata_version = 0u; }
    if (out_flip_y != NULL) { *out_flip_y = 0u; }
    if (out_argument_buffers != NULL) { *out_argument_buffers = 0u; }

    void *ver_sym = NULL;
    void *cfg_sym = NULL;
    if (!lookup_owned_symbol(raw_handle, "vkGetVersionStringsMVK", &ver_sym)) {
        return -1;
    }
    if (!lookup_owned_symbol(raw_handle, "vkGetMoltenVKConfigurationMVK", &cfg_sym)) {
        return -1;
    }
    typedef void (*pfn_ver_t)(char *, uint32_t, char *, uint32_t);
    typedef int32_t (*pfn_cfg_t)(uint64_t, void *, size_t *);
    pfn_ver_t get_ver = NULL;
    pfn_cfg_t get_cfg = NULL;
    memcpy(&get_ver, &ver_sym, sizeof(get_ver));
    memcpy(&get_cfg, &cfg_sym, sizeof(get_cfg));

    char mvk_ver[64];
    char vk_ver[64];
    memset(mvk_ver, 0, sizeof(mvk_ver));
    memset(vk_ver, 0, sizeof(vk_ver));
    get_ver(mvk_ver, (uint32_t)sizeof(mvk_ver), vk_ver, (uint32_t)sizeof(vk_ver));
    mvk_ver[sizeof(mvk_ver) - 1u] = '\0';

    uint32_t maj = 0u;
    uint32_t min = 0u;
    uint32_t pat = 0u;
    const char *p = mvk_ver;
    if (!parse_u32_token(p, &p, &maj) || *p != '.'
        || !parse_u32_token(p + 1, &p, &min) || *p != '.'
        || !parse_u32_token(p + 1, &p, &pat) || *p != '\0') {
        return -1;
    }

    uint64_t prefix[19];
    memset(prefix, 0, sizeof(prefix));
    size_t sz = sizeof(prefix);
    int32_t rc = get_cfg(0u, prefix, &sz);
    if ((rc != ASPF_VK_SUCCESS && rc != ASPF_VK_INCOMPLETE) || sz < 148u) {
        return -1;
    }

    uint32_t meta_ver = 0u;
    void *meta_sym = NULL;
    if (lookup_owned_symbol(raw_handle, "portSetShaderMetadataMVK1", &meta_sym)) {
        meta_ver = 1u;
    }
    if (out_major != NULL) { *out_major = maj; }
    if (out_minor != NULL) { *out_minor = min; }
    if (out_patch != NULL) { *out_patch = pat; }
    if (out_metadata_version != NULL) { *out_metadata_version = meta_ver; }
    if (out_flip_y != NULL) { *out_flip_y = (prefix[0] >> 32) != 0u ? 1u : 0u; }
    if (out_argument_buffers != NULL) { *out_argument_buffers = (uint32_t)prefix[18] != 0u ? 1u : 0u; }
    return 0;
}

int32_t aspf_mvk_set_workgroup_size(
    uint64_t raw_handle,
    uint64_t shader_module,
    uint32_t x,
    uint32_t y,
    uint32_t z) {
    if (shader_module == 0u) {
        return -1;
    }
    void *sym = NULL;
    if (!lookup_owned_symbol(raw_handle, "vkSetWorkgroupSizeMVK", &sym)) {
        return -1;
    }
    typedef void (*pfn_t)(uint64_t, uint32_t, uint32_t, uint32_t);
    pfn_t f = NULL;
    memcpy(&f, &sym, sizeof(f));
    f(shader_module, x, y, z);
    return 0;
}

int32_t aspf_mvk_set_shader_metadata_v1(
    uint64_t raw_handle,
    uint64_t shader_module,
    const uint32_t *words,
    uint64_t word_count,
    const uint8_t *entry_bytes,
    uint64_t entry_len,
    const uint32_t *bindings_flat5,
    uint64_t binding_count,
    uint32_t stage,
    uint32_t attribute_mask,
    uint32_t sizes_buffer,
    uint32_t flip_y,
    uint32_t argument_buffers,
    int32_t *out_vk_result) {
    if (out_vk_result != NULL) {
        *out_vk_result = ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    if (shader_module == 0u || (word_count > 0u && words == NULL) || (binding_count > 0u && bindings_flat5 == NULL)) {
        return -1;
    }
    char centry[ASPF_MVK_MAX_SYM];
    if (!copy_cstr(entry_bytes, entry_len, centry, sizeof(centry))) {
        return -1;
    }
    void *sym = NULL;
    if (!lookup_owned_symbol(raw_handle, "portSetShaderMetadataMVK1", &sym)) {
        return -1;
    }
    aspf_pf_shader_v1_t meta;
    memset(&meta, 0, sizeof(meta));
    meta.words = word_count > 0u ? words : NULL;
    meta.count = (size_t)word_count;
    meta.entry = centry;
    meta.bindings = binding_count > 0u ? (const uint32_t (*)[5])(const void *)bindings_flat5 : NULL;
    meta.binding_count = (size_t)binding_count;
    meta.stage = stage;
    meta.attribute_mask = attribute_mask;
    meta.sizes_buffer = sizes_buffer;
    meta.flip_y = flip_y != 0u ? 1u : 0u;
    meta.argument_buffers = argument_buffers != 0u ? 1u : 0u;
    typedef int32_t (*pfn_t)(uint64_t, const aspf_pf_shader_v1_t *);
    pfn_t f = NULL;
    memcpy(&f, &sym, sizeof(f));
    int32_t rc = f(shader_module, &meta);
    if (out_vk_result != NULL) {
        *out_vk_result = rc;
    }
    return 0;
}

#define ASPF_MVK_STYPE_SHADER_MODULE_CI     16u
#define ASPF_MVK_PATCH_SET_MODULE           1ull
#define ASPF_MVK_PATCH_SET_NAME             2ull
#define ASPF_MVK_PATCH_SET_INLINE_SPV       4ull
#define ASPF_MVK_PATCH_CLEAR_SPEC_AND_PNEXT 8ull
#define ASPF_MVK_PATCH_STRIDE               7u
#define ASPF_MVK_MAX_PATCH_STAGES           64u
#define ASPF_MVK_MAX_SHADER_BYTES           (64ull * 1024ull * 1024ull)

typedef struct aspf_vk_shader_module_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
    size_t code_size;
    const uint32_t *p_code;
} aspf_vk_shader_module_ci_t;
_Static_assert(sizeof(aspf_vk_shader_module_ci_t) == 40u, "VkShaderModuleCreateInfo size");
_Static_assert(offsetof(aspf_vk_shader_module_ci_t, code_size) == 24u, "VkShaderModuleCreateInfo codeSize");
_Static_assert(offsetof(aspf_vk_shader_module_ci_t, p_code) == 32u, "VkShaderModuleCreateInfo pCode");

typedef struct aspf_vk_shader_stage_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t stage;
    uint64_t module;
    const char *p_name;
    const void *p_spec;
} aspf_vk_shader_stage_ci_t;
_Static_assert(sizeof(aspf_vk_shader_stage_ci_t) == 48u, "VkPipelineShaderStageCreateInfo size");
_Static_assert(offsetof(aspf_vk_shader_stage_ci_t, module) == 24u, "stage module offset");
_Static_assert(offsetof(aspf_vk_shader_stage_ci_t, p_name) == 32u, "stage pName offset");
_Static_assert(offsetof(aspf_vk_shader_stage_ci_t, p_spec) == 40u, "stage pSpecializationInfo offset");

typedef struct aspf_vk_compute_pipeline_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
    aspf_vk_shader_stage_ci_t stage;
    uint64_t layout;
    uint64_t base_handle;
    int32_t base_index;
    uint32_t pad2;
} aspf_vk_compute_pipeline_ci_t;
_Static_assert(sizeof(aspf_vk_compute_pipeline_ci_t) == 96u, "VkComputePipelineCreateInfo size");
_Static_assert(offsetof(aspf_vk_compute_pipeline_ci_t, stage) == 24u, "compute stage offset");

typedef struct aspf_vk_graphics_pipeline_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t stage_count;
    const aspf_vk_shader_stage_ci_t *p_stages;
    uint8_t tail[112];
} aspf_vk_graphics_pipeline_ci_t;
_Static_assert(sizeof(aspf_vk_graphics_pipeline_ci_t) == 144u, "VkGraphicsPipelineCreateInfo size");
_Static_assert(offsetof(aspf_vk_graphics_pipeline_ci_t, stage_count) == 20u, "graphics stageCount offset");
_Static_assert(offsetof(aspf_vk_graphics_pipeline_ci_t, p_stages) == 24u, "graphics pStages offset");

typedef struct aspf_mvk_inline_arena {
    aspf_vk_shader_module_ci_t *infos;
    uint32_t **buffers;
    uint64_t count;
    uint64_t cap;
} aspf_mvk_inline_arena_t;

static void inline_arena_free(aspf_mvk_inline_arena_t *a) {
    if (a == NULL) {
        return;
    }
    if (a->buffers != NULL) {
        for (uint64_t i = 0u; i < a->count; i++) {
            free(a->buffers[i]);
        }
        free(a->buffers);
    }
    free(a->infos);
    a->infos = NULL;
    a->buffers = NULL;
    a->count = 0u;
    a->cap = 0u;
}

static bool apply_stage_patch(
    aspf_vk_shader_stage_ci_t *stage,
    const uint64_t *row,
    const uint8_t *blob_bytes,
    uint64_t blob_len,
    aspf_mvk_inline_arena_t *arena) {
    uint64_t flags = row[2];
    uint64_t new_module = row[3];
    uint64_t name_off = row[4];
    uint64_t words_off = row[5];
    uint64_t words_bytes = row[6];
    if ((flags & ASPF_MVK_PATCH_CLEAR_SPEC_AND_PNEXT) != 0ull) {
        stage->p_next = NULL;
        stage->p_spec = NULL;
    }
    if ((flags & ASPF_MVK_PATCH_SET_MODULE) != 0ull) {
        stage->module = new_module;
    }
    if ((flags & ASPF_MVK_PATCH_SET_NAME) != 0ull) {
        if (blob_bytes == NULL || name_off >= blob_len) {
            return false;
        }
        if (memchr(blob_bytes + name_off, 0, (size_t)(blob_len - name_off)) == NULL) {
            return false;
        }
        stage->p_name = (const char *)(blob_bytes + name_off);
    }
    if ((flags & ASPF_MVK_PATCH_SET_INLINE_SPV) != 0ull) {
        if (arena == NULL || arena->count >= arena->cap || blob_bytes == NULL) {
            return false;
        }
        if (words_bytes == 0ull || (words_bytes & 3ull) != 0ull || words_bytes > ASPF_MVK_MAX_SHADER_BYTES) {
            return false;
        }
        if (words_off > blob_len || words_bytes > blob_len - words_off) {
            return false;
        }
        uint32_t *copy = (uint32_t *)malloc((size_t)words_bytes);
        if (copy == NULL) {
            return false;
        }
        memcpy(copy, blob_bytes + words_off, (size_t)words_bytes);
        uint64_t slot = arena->count++;
        arena->buffers[slot] = copy;
        memset(&arena->infos[slot], 0, sizeof(arena->infos[slot]));
        arena->infos[slot].s_type = ASPF_MVK_STYPE_SHADER_MODULE_CI;
        arena->infos[slot].code_size = (size_t)words_bytes;
        arena->infos[slot].p_code = copy;
        stage->p_next = &arena->infos[slot];
    }
    return true;
}

static bool init_inline_arena(aspf_mvk_inline_arena_t *arena, const uint64_t *patches_flat7, uint64_t patch_count) {
    memset(arena, 0, sizeof(*arena));
    uint64_t needed = 0u;
    for (uint64_t i = 0u; i < patch_count; i++) {
        if ((patches_flat7[i * ASPF_MVK_PATCH_STRIDE + 2u] & ASPF_MVK_PATCH_SET_INLINE_SPV) != 0ull) {
            needed += 1u;
        }
    }
    if (needed == 0u) {
        return true;
    }
    arena->infos = (aspf_vk_shader_module_ci_t *)calloc((size_t)needed, sizeof(aspf_vk_shader_module_ci_t));
    arena->buffers = (uint32_t **)calloc((size_t)needed, sizeof(uint32_t *));
    if (arena->infos == NULL || arena->buffers == NULL) {
        inline_arena_free(arena);
        return false;
    }
    arena->cap = needed;
    return true;
}

int32_t aspf_mvk_create_shader_module(
    uint64_t create_fn_ptr,
    uint64_t device,
    const uint32_t *words,
    uint64_t code_size_bytes,
    uint64_t *out_module) {
    if (out_module != NULL) {
        *out_module = 0u;
    }
    if (create_fn_ptr == 0u || device == 0u || words == NULL || out_module == NULL
        || code_size_bytes == 0u || code_size_bytes > ASPF_MVK_MAX_SHADER_BYTES) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    aspf_vk_shader_module_ci_t ci;
    memset(&ci, 0, sizeof(ci));
    ci.s_type = ASPF_MVK_STYPE_SHADER_MODULE_CI;
    ci.code_size = (size_t)code_size_bytes;
    ci.p_code = words;
    typedef int32_t (*pfn_t)(uint64_t, const aspf_vk_shader_module_ci_t *, const void *, uint64_t *);
    void *raw = (void *)(uintptr_t)create_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    uint64_t mod = 0u;
    int32_t rc = f(device, &ci, NULL, &mod);
    *out_module = mod;
    return rc;
}

int32_t aspf_mvk_create_compute_pipelines(
    uint64_t create_fn_ptr,
    uint64_t device,
    uint64_t pipeline_cache,
    uint32_t count,
    uint64_t guest_infos_va,
    const uint64_t *patches_flat7,
    uint64_t patch_count,
    const uint8_t *blob_bytes,
    uint64_t blob_len,
    uint64_t *out_pipelines) {
    if (out_pipelines != NULL && count > 0u) {
        memset(out_pipelines, 0, (size_t)count * sizeof(uint64_t));
    }
    if (create_fn_ptr == 0u || device == 0u || count == 0u || guest_infos_va == 0u || out_pipelines == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    if (patch_count > 0u && patches_flat7 == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    aspf_vk_compute_pipeline_ci_t *infos =
        (aspf_vk_compute_pipeline_ci_t *)malloc((size_t)count * sizeof(aspf_vk_compute_pipeline_ci_t));
    if (infos == NULL) {
        return ASPF_VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    memcpy(infos, (const void *)(uintptr_t)guest_infos_va, (size_t)count * sizeof(aspf_vk_compute_pipeline_ci_t));
    aspf_mvk_inline_arena_t arena;
    if (!init_inline_arena(&arena, patches_flat7, patch_count)) {
        free(infos);
        return ASPF_VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    for (uint64_t i = 0u; i < patch_count; i++) {
        const uint64_t *row = &patches_flat7[i * ASPF_MVK_PATCH_STRIDE];
        if (row[0] >= (uint64_t)count || row[1] != 0ull
            || !apply_stage_patch(&infos[row[0]].stage, row, blob_bytes, blob_len, &arena)) {
            inline_arena_free(&arena);
            free(infos);
            return ASPF_VK_ERROR_INITIALIZATION_FAILED;
        }
    }
    typedef int32_t (*pfn_t)(uint64_t, uint64_t, uint32_t, const aspf_vk_compute_pipeline_ci_t *, const void *, uint64_t *);
    void *raw = (void *)(uintptr_t)create_fn_ptr;
    pfn_t f = NULL;
    memcpy(&f, &raw, sizeof(f));
    int32_t rc = f(device, pipeline_cache, count, infos, NULL, out_pipelines);
    inline_arena_free(&arena);
    free(infos);
    return rc;
}

int32_t aspf_mvk_create_graphics_pipelines(
    uint64_t create_fn_ptr,
    uint64_t device,
    uint64_t pipeline_cache,
    uint32_t count,
    uint64_t guest_infos_va,
    const uint64_t *patches_flat7,
    uint64_t patch_count,
    const uint8_t *blob_bytes,
    uint64_t blob_len,
    uint64_t *out_pipelines) {
    if (out_pipelines != NULL && count > 0u) {
        memset(out_pipelines, 0, (size_t)count * sizeof(uint64_t));
    }
    if (create_fn_ptr == 0u || device == 0u || count == 0u || guest_infos_va == 0u || out_pipelines == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    if (patch_count > 0u && patches_flat7 == NULL) {
        return ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    aspf_vk_graphics_pipeline_ci_t *infos =
        (aspf_vk_graphics_pipeline_ci_t *)malloc((size_t)count * sizeof(aspf_vk_graphics_pipeline_ci_t));
    aspf_vk_shader_stage_ci_t **stage_copies =
        (aspf_vk_shader_stage_ci_t **)calloc((size_t)count, sizeof(aspf_vk_shader_stage_ci_t *));
    if (infos == NULL || stage_copies == NULL) {
        free(infos);
        free(stage_copies);
        return ASPF_VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    memcpy(infos, (const void *)(uintptr_t)guest_infos_va, (size_t)count * sizeof(aspf_vk_graphics_pipeline_ci_t));
    aspf_mvk_inline_arena_t arena;
    if (!init_inline_arena(&arena, patches_flat7, patch_count)) {
        free(infos);
        free(stage_copies);
        return ASPF_VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    int32_t rc = ASPF_VK_SUCCESS;
    for (uint64_t i = 0u; i < patch_count; i++) {
        const uint64_t *row = &patches_flat7[i * ASPF_MVK_PATCH_STRIDE];
        uint64_t pi = row[0];
        uint64_t si = row[1];
        if (pi >= (uint64_t)count) {
            rc = ASPF_VK_ERROR_INITIALIZATION_FAILED;
            goto cleanup;
        }
        uint32_t sc = infos[pi].stage_count;
        if (si >= (uint64_t)sc || sc > ASPF_MVK_MAX_PATCH_STAGES || infos[pi].p_stages == NULL) {
            rc = ASPF_VK_ERROR_INITIALIZATION_FAILED;
            goto cleanup;
        }
        if (stage_copies[pi] == NULL) {
            stage_copies[pi] = (aspf_vk_shader_stage_ci_t *)malloc((size_t)sc * sizeof(aspf_vk_shader_stage_ci_t));
            if (stage_copies[pi] == NULL) {
                rc = ASPF_VK_ERROR_OUT_OF_HOST_MEMORY;
                goto cleanup;
            }
            memcpy(stage_copies[pi], infos[pi].p_stages, (size_t)sc * sizeof(aspf_vk_shader_stage_ci_t));
            infos[pi].p_stages = stage_copies[pi];
        }
        if (!apply_stage_patch(&stage_copies[pi][si], row, blob_bytes, blob_len, &arena)) {
            rc = ASPF_VK_ERROR_INITIALIZATION_FAILED;
            goto cleanup;
        }
    }
    {
        typedef int32_t (*pfn_t)(uint64_t, uint64_t, uint32_t, const aspf_vk_graphics_pipeline_ci_t *, const void *, uint64_t *);
        void *raw = (void *)(uintptr_t)create_fn_ptr;
        pfn_t f = NULL;
        memcpy(&f, &raw, sizeof(f));
        rc = f(device, pipeline_cache, count, infos, NULL, out_pipelines);
    }
cleanup:
    for (uint32_t i = 0u; i < count; i++) {
        free(stage_copies[i]);
    }
    free(stage_copies);
    inline_arena_free(&arena);
    free(infos);
    return rc;
}

int32_t aspf_mvk_symbol_path(
    uint64_t raw_handle,
    const uint8_t *sym_bytes,
    uint64_t sym_len,
    uint8_t *out_path,
    uint64_t out_cap,
    uint64_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    char cname[ASPF_MVK_MAX_SYM];
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (out_path == NULL || out_cap == 0u
        || !decode_handle(raw_handle, &idx, &gen)
        || !copy_cstr(sym_bytes, sym_len, cname, sizeof(cname))) {
        return -1;
    }
    void *sym = NULL;
    pthread_mutex_lock(&g_mvk_mu);
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        if (strcmp(cname, "vkGetInstanceProcAddr") == 0) {
            aspf_vk_gipa_t gipa = g_mvk_slots[idx].gipa;
            memcpy(&sym, &gipa, sizeof(sym));
        } else {
            sym = dlsym(g_mvk_slots[idx].dl_handle, cname);
        }
    }
    pthread_mutex_unlock(&g_mvk_mu);
    if (sym == NULL) {
        return -1;
    }
    Dl_info info;
    memset(&info, 0, sizeof(info));
    if (dladdr(sym, &info) == 0 || info.dli_fname == NULL || info.dli_fname[0] == '\0') {
        return -1;
    }
    char resolved[PATH_MAX];
    const char *src = realpath(info.dli_fname, resolved);
    if (src == NULL) {
        return -1;
    }
    size_t n = strlen(src);
    if ((uint64_t)n > out_cap) {
        return -1;
    }
    memcpy(out_path, src, n);
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
    return 0;
}

int32_t aspf_mvk_query_sealed_utilities_v1(
    uint64_t raw_handle,
    uint32_t *out_present,
    uint32_t *out_version) {
    if (out_present != NULL) { *out_present = 0u; }
    if (out_version != NULL) { *out_version = 0u; }
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen)) {
        return -1;
    }
    void *sym = NULL;
    void *gipa_ptr = NULL;
    bool live = false;
    pthread_mutex_lock(&g_mvk_mu);
    if (g_mvk_slots[idx].live && g_mvk_slots[idx].generation == gen) {
        live = true;
        aspf_vk_gipa_t gipa = g_mvk_slots[idx].gipa;
        memcpy(&gipa_ptr, &gipa, sizeof(gipa_ptr));
        sym = dlsym(g_mvk_slots[idx].dl_handle, "portSealedUtilitiesMVK1");
    }
    pthread_mutex_unlock(&g_mvk_mu);
    if (!live || gipa_ptr == NULL) {
        return -1;
    }
    if (sym == NULL) {
        return 0;
    }
    if (aspf_mvk_same_image((uint64_t)(uintptr_t)sym, (uint64_t)(uintptr_t)gipa_ptr) == 0) {
        return -2;
    }
    typedef uint32_t (*pfn_ver_t)(void);
    pfn_ver_t f = NULL;
    memcpy(&f, &sym, sizeof(f));
    uint32_t ver = f();
    if (out_present != NULL) { *out_present = 1u; }
    if (out_version != NULL) { *out_version = ver; }
    return 0;
}

int32_t aspf_mvk_setenv(
    const uint8_t *name_bytes,
    uint64_t name_len,
    const uint8_t *val_bytes,
    uint64_t val_len) {
    char cname[ASPF_MVK_MAX_SYM];
    if (!copy_cstr(name_bytes, name_len, cname, sizeof(cname)) || strchr(cname, '=') != NULL) {
        return -1;
    }
    char cval[ASPF_MVK_MAX_PATH];
    if (val_len == 0u) {
        cval[0] = '\0';
    } else if (!copy_cstr(val_bytes, val_len, cval, sizeof(cval))) {
        return -1;
    }
    return setenv(cname, cval, 1) == 0 ? 0 : -1;
}

int32_t aspf_mvk_unsetenv(
    const uint8_t *name_bytes,
    uint64_t name_len) {
    char cname[ASPF_MVK_MAX_SYM];
    if (!copy_cstr(name_bytes, name_len, cname, sizeof(cname)) || strchr(cname, '=') != NULL) {
        return -1;
    }
    return unsetenv(cname) == 0 ? 0 : -1;
}

#if defined(__APPLE__)
static id mvk_objc_layer_for_sel(uint64_t layer_raw, SEL sel) {
    if (layer_raw == 0u || (layer_raw & 7u) != 0u) {
        return nil;
    }
    id layer = (id)(uintptr_t)layer_raw;
    Class cls = object_getClass(layer);
    if (cls == Nil || !class_respondsToSelector(cls, sel)) {
        return nil;
    }
    return layer;
}
#endif

int32_t aspf_mvk_get_layer_drawable_size(
    uint64_t layer_raw,
    double *out_w,
    double *out_h) {
    if (out_w != NULL) { *out_w = 0.0; }
    if (out_h != NULL) { *out_h = 0.0; }
    if (out_w == NULL || out_h == NULL) {
        return 0;
    }
#if defined(__APPLE__)
    SEL sel = sel_registerName("drawableSize");
    id layer = mvk_objc_layer_for_sel(layer_raw, sel);
    if (layer == nil) {
        return 0;
    }
    CGSize sz = ((CGSize (*)(id, SEL))objc_msgSend)(layer, sel);
    if (!isfinite(sz.width) || !isfinite(sz.height)) {
        return 0;
    }
    *out_w = (double)sz.width;
    *out_h = (double)sz.height;
    return 1;
#else
    (void)layer_raw;
    return 0;
#endif
}

int32_t aspf_mvk_set_layer_drawable_size(
    uint64_t layer_raw,
    double width,
    double height) {
#if defined(__APPLE__)
    if (!isfinite(width) || !isfinite(height) || width <= 0.0 || height <= 0.0) {
        return 0;
    }
    SEL sel = sel_registerName("setDrawableSize:");
    id layer = mvk_objc_layer_for_sel(layer_raw, sel);
    if (layer == nil) {
        return 0;
    }
    CGSize sz = CGSizeMake((CGFloat)width, (CGFloat)height);
    ((void (*)(id, SEL, CGSize))objc_msgSend)(layer, sel, sz);
    return 1;
#else
    (void)layer_raw;
    (void)width;
    (void)height;
    return 0;
#endif
}
