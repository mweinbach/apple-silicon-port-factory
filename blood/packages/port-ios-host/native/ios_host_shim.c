// SPDX-License-Identifier: MIT OR Apache-2.0
// Minimal C11 state and PortIosConfig copy shim for `port-ios-host`.
// Keeps process-lifetime borrowed C strings and the single-start atomic flag
// inside `port-ios-host` without consuming any `port-guest-mem` TLS/global slot.

#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum {
    ASPF_IOS_CFG_FIELDS = 4,
    ASPF_IOS_MAX_STR_LEN = 4096,
};

struct aspf_ios_cfg_pack {
    char *fields[ASPF_IOS_CFG_FIELDS];
};

static _Atomic int g_ios_started = 0;
static _Atomic uintptr_t g_ios_error = 0;
static _Atomic uintptr_t g_ios_log_path = 0;

int32_t aspf_ios_try_begin_start(void);
void aspf_ios_clear_started(void);
void aspf_ios_set_error(const uint8_t *buf, uint64_t len);
const uint8_t *aspf_ios_get_error(void);
const uint8_t *aspf_ios_get_log_path(void);
uint64_t aspf_ios_clone_cfg(uint64_t cfg_raw);
int64_t aspf_ios_cfg_field(uint64_t pack_raw, uint32_t field_idx, uint8_t *out, uint64_t cap);
void aspf_ios_free_cfg(uint64_t pack_raw);

int32_t aspf_ios_try_begin_start(void) {
    int expected = 0;
    return atomic_compare_exchange_strong_explicit(
        &g_ios_started,
        &expected,
        1,
        memory_order_acq_rel,
        memory_order_acquire
    ) ? 1 : 0;
}

void aspf_ios_clear_started(void) {
    atomic_store_explicit(&g_ios_started, 0, memory_order_release);
}

void aspf_ios_set_error(const uint8_t *buf, uint64_t len) {
    if (buf == NULL || len == 0) {
        return;
    }
    if (atomic_load_explicit(&g_ios_error, memory_order_acquire) != 0) {
        return;
    }
    if (len > ASPF_IOS_MAX_STR_LEN) {
        len = ASPF_IOS_MAX_STR_LEN;
    }
    char *copy = (char *)malloc((size_t)len + 1u);
    if (copy == NULL) {
        return;
    }
    for (uint64_t i = 0; i < len; ++i) {
        uint8_t ch = buf[i];
        copy[i] = (ch == 0u) ? ' ' : (char)ch;
    }
    copy[len] = '\0';
    uintptr_t expected = 0;
    if (!atomic_compare_exchange_strong_explicit(
            &g_ios_error,
            &expected,
            (uintptr_t)copy,
            memory_order_acq_rel,
            memory_order_acquire)) {
        free(copy);
    }
}

const uint8_t *aspf_ios_get_error(void) {
    return (const uint8_t *)atomic_load_explicit(&g_ios_error, memory_order_acquire);
}

const uint8_t *aspf_ios_get_log_path(void) {
    return (const uint8_t *)atomic_load_explicit(&g_ios_log_path, memory_order_acquire);
}

static char *aspf_ios_dup_cstr(const char *src) {
    if (src == NULL || src[0] == '\0') {
        return NULL;
    }
    size_t n = 0;
    while (n < ASPF_IOS_MAX_STR_LEN && src[n] != '\0') {
        ++n;
    }
    char *dst = (char *)malloc(n + 1u);
    if (dst == NULL) {
        return NULL;
    }
    memcpy(dst, src, n);
    dst[n] = '\0';
    return dst;
}

uint64_t aspf_ios_clone_cfg(uint64_t cfg_raw) {
    struct aspf_ios_cfg_pack *pack =
        (struct aspf_ios_cfg_pack *)calloc(1u, sizeof(*pack));
    if (pack == NULL) {
        return 0;
    }
    if (cfg_raw != 0) {
        const char *ptrs[ASPF_IOS_CFG_FIELDS];
        memcpy(ptrs, (const void *)(uintptr_t)cfg_raw, sizeof(ptrs));
        for (int i = 0; i < ASPF_IOS_CFG_FIELDS; ++i) {
            pack->fields[i] = aspf_ios_dup_cstr(ptrs[i]);
        }
    }
    return (uint64_t)(uintptr_t)pack;
}

int64_t aspf_ios_cfg_field(uint64_t pack_raw, uint32_t field_idx, uint8_t *out, uint64_t cap) {
    if (pack_raw == 0 || field_idx >= ASPF_IOS_CFG_FIELDS) {
        return 0;
    }
    const struct aspf_ios_cfg_pack *pack =
        (const struct aspf_ios_cfg_pack *)(uintptr_t)pack_raw;
    const char *src = pack->fields[field_idx];
    if (src == NULL) {
        return 0;
    }
    size_t n = strlen(src);
    if (out == NULL || (uint64_t)n > cap) {
        return -1;
    }
    memcpy(out, src, n);
    return (int64_t)n;
}

void aspf_ios_free_cfg(uint64_t pack_raw) {
    if (pack_raw == 0) {
        return;
    }
    struct aspf_ios_cfg_pack *pack =
        (struct aspf_ios_cfg_pack *)(uintptr_t)pack_raw;
    for (int i = 0; i < ASPF_IOS_CFG_FIELDS; ++i) {
        free(pack->fields[i]);
    }
    free(pack);
}
