/* Clean-room MIT/Apache-2.0 optional POSIX dlopen shim for external Vulkan ICDs.
 * Disabled by default; native vulkan-metal remains the default backend.
 */
#define _POSIX_C_SOURCE 200809L

#include "moltenvk_bridge.h"

#include <dlfcn.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>

#define ASPF_MVK_MAX_SLOTS 16u
#define ASPF_MVK_MAX_PATH  4096u
#define ASPF_MVK_MAX_SYM   256u
#define ASPF_MVK_SLOT_MASK 0x00FFFFFFu

typedef void (*aspf_vk_void_fn_t)(void);
typedef aspf_vk_void_fn_t (*aspf_vk_gipa_t)(uint64_t, const char *);
typedef aspf_vk_void_fn_t (*aspf_vk_gdpa_t)(uint64_t, const char *);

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
