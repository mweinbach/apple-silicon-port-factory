// SPDX-License-Identifier: MIT OR Apache-2.0
// Minimal C11 state, PortIosConfig copy shim, log-path derivation, exit-code
// storage, and legacy v6 -> v7 static AOT descriptor adapter for `port-ios-host`.
// Keeps process-lifetime borrowed C strings, descriptors, and atomic flags
// inside `port-ios-host` without consuming any `port-guest-mem` TLS/global slot.

#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum {
    ASPF_IOS_CFG_FIELDS = 4,
    ASPF_IOS_MAX_STR_LEN = 4096,
    ASPF_IOS_SAOT_MAGIC = 0x53414F54u,
    ASPF_IOS_SAOT_VERSION_V7 = 7u,
    ASPF_IOS_SAOT_MAX_ENTRIES = (1u << 24),
};

struct aspf_ios_cfg_pack {
    char *fields[ASPF_IOS_CFG_FIELDS];
};

// Matches `StaticAotEntry`, `StaticAotModuleDesc` (120 B), and
// `StaticAotModuleDescV7` (136 B) in `ios/PortHost/PortHost-Bridging-Header.h`.
struct aspf_ios_saot_entry {
    uint32_t rva;
    uint32_t code_offset;
    uint32_t flags;
};

struct aspf_ios_saot_desc_v6 {
    uint32_t magic;
    uint32_t version;
    uint64_t knobs;
    uint64_t image_base;
    uint64_t image_size;
    uint64_t image_hash[2];
    uintptr_t code_base;
    uint32_t code_len;
    uint32_t enter_off;
    uint32_t lookup_rip_off;
    uint32_t flags;
    uint32_t entry_count;
    uint32_t _pad;
    const struct aspf_ios_saot_entry *entries;
    const char *module_name;
    uint64_t *got_slots;
    const void *got_entries;
    uint32_t got_count;
    uint32_t _got_pad;
};

struct aspf_ios_saot_desc_v7 {
    struct aspf_ios_saot_desc_v6 v6;
    uint64_t codegen_hash_lo;
    uint64_t codegen_hash_hi;
};

struct aspf_ios_saot_node {
    struct aspf_ios_saot_desc_v7 desc;
    struct aspf_ios_saot_entry *owned_entries;
    char *owned_name;
    struct aspf_ios_saot_node *next;
};

#if defined(__LP64__) && defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(struct aspf_ios_saot_entry) == 12u, "StaticAotEntry must be 12 bytes");
_Static_assert(sizeof(struct aspf_ios_saot_desc_v6) == 120u, "StaticAotModuleDesc v6 must be 120 bytes");
_Static_assert(sizeof(struct aspf_ios_saot_desc_v7) == 136u, "StaticAotModuleDescV7 must be 136 bytes");
_Static_assert(offsetof(struct aspf_ios_saot_desc_v7, codegen_hash_lo) == 120u, "codegen_hash_lo offset");
_Static_assert(offsetof(struct aspf_ios_saot_desc_v7, codegen_hash_hi) == 128u, "codegen_hash_hi offset");
_Static_assert(offsetof(struct aspf_ios_saot_node, desc) == 0u, "desc must be at offset 0");
#endif

// Defined in `blood/packages/port-guest-mem/native/guest_mem.c`.
extern void port_static_aot_register_desc(const void *desc);

static _Atomic int g_ios_started = 0;
static _Atomic int g_ios_exit_requested = 0;
static _Atomic uint32_t g_ios_exit_code = 0;
static _Atomic uintptr_t g_ios_error = 0;
static _Atomic uintptr_t g_ios_log_path = 0;
static _Atomic uintptr_t g_ios_saot_head = 0;

int32_t aspf_ios_try_begin_start(void);
void aspf_ios_clear_started(void);
void aspf_ios_set_exit_code(uint32_t code);
uint32_t aspf_ios_get_exit_code(void);
int32_t aspf_ios_exit_requested(void);
void aspf_ios_set_error(const uint8_t *buf, uint64_t len);
const uint8_t *aspf_ios_get_error(void);
void aspf_ios_set_log_path(const uint8_t *buf, uint64_t len);
void aspf_ios_init_log_path(uint64_t pack_raw);
const uint8_t *aspf_ios_get_log_path(void);
int64_t aspf_ios_read_cstr(uint64_t cstr_raw, uint8_t *out, uint64_t cap);
uint64_t aspf_ios_clone_cfg(uint64_t cfg_raw);
int64_t aspf_ios_cfg_field(uint64_t pack_raw, uint32_t field_idx, uint8_t *out, uint64_t cap);
void aspf_ios_free_cfg(uint64_t pack_raw);
int32_t aspf_ios_register_static_aot(
    uint64_t module_name_raw,
    uint64_t code_base,
    uint64_t entries_raw,
    uint64_t entry_count
);

int32_t aspf_ios_try_begin_start(void) {
    int expected = 0;
    if (!atomic_compare_exchange_strong_explicit(
            &g_ios_started,
            &expected,
            1,
            memory_order_acq_rel,
            memory_order_acquire)) {
        return 0;
    }
    atomic_store_explicit(&g_ios_exit_code, 0u, memory_order_release);
    atomic_store_explicit(&g_ios_exit_requested, 0, memory_order_release);
    return 1;
}

void aspf_ios_clear_started(void) {
    atomic_store_explicit(&g_ios_started, 0, memory_order_release);
}

void aspf_ios_set_exit_code(uint32_t code) {
    atomic_store_explicit(&g_ios_exit_code, code, memory_order_release);
    atomic_store_explicit(&g_ios_exit_requested, 1, memory_order_release);
}

uint32_t aspf_ios_get_exit_code(void) {
    return atomic_load_explicit(&g_ios_exit_code, memory_order_acquire);
}

int32_t aspf_ios_exit_requested(void) {
    return atomic_load_explicit(&g_ios_exit_requested, memory_order_acquire) != 0 ? 1 : 0;
}

static void aspf_ios_publish_once_str(_Atomic uintptr_t *slot, const uint8_t *buf, uint64_t len, int reject_nul) {
    if (buf == NULL || len == 0) {
        return;
    }
    if (atomic_load_explicit(slot, memory_order_acquire) != 0) {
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
        if (ch == 0u) {
            if (reject_nul) {
                free(copy);
                return;
            }
            copy[i] = ' ';
        } else {
            copy[i] = (char)ch;
        }
    }
    copy[len] = '\0';
    uintptr_t expected = 0;
    if (!atomic_compare_exchange_strong_explicit(
            slot,
            &expected,
            (uintptr_t)copy,
            memory_order_acq_rel,
            memory_order_acquire)) {
        free(copy);
    }
}

void aspf_ios_set_error(const uint8_t *buf, uint64_t len) {
    aspf_ios_publish_once_str(&g_ios_error, buf, len, 0);
}

const uint8_t *aspf_ios_get_error(void) {
    return (const uint8_t *)atomic_load_explicit(&g_ios_error, memory_order_acquire);
}

void aspf_ios_set_log_path(const uint8_t *buf, uint64_t len) {
    aspf_ios_publish_once_str(&g_ios_log_path, buf, len, 1);
}

static const char *aspf_ios_nonempty_env(const char *name) {
    const char *v = getenv(name);
    if (v == NULL || v[0] == '\0') {
        return NULL;
    }
    return v;
}

void aspf_ios_init_log_path(uint64_t pack_raw) {
    if (atomic_load_explicit(&g_ios_log_path, memory_order_acquire) != 0) {
        return;
    }
    const char *drive_c = NULL;
    if (pack_raw != 0) {
        const struct aspf_ios_cfg_pack *pack =
            (const struct aspf_ios_cfg_pack *)(uintptr_t)pack_raw;
        if (pack->fields[3] != NULL && pack->fields[3][0] != '\0') {
            drive_c = pack->fields[3];
        }
    }
    const char *base = NULL;
    const char *suffix = "/port-runner.log";
    if ((base = aspf_ios_nonempty_env("PORT_LOG_DIR")) != NULL) {
        suffix = "/port-runner.log";
    } else if ((base = aspf_ios_nonempty_env("AW2_LOG_DIR")) != NULL) {
        suffix = "/port-runner.log";
    } else if (drive_c != NULL) {
        base = drive_c;
        suffix = "/Logs/port-runner.log";
    } else if ((base = aspf_ios_nonempty_env("TRANSLATOR_HOME")) != NULL) {
        suffix = "/Logs/port-runner.log";
    } else if ((base = aspf_ios_nonempty_env("HOME")) != NULL) {
        suffix = "/Documents/Logs/port-runner.log";
    } else if ((base = aspf_ios_nonempty_env("TMPDIR")) != NULL) {
        suffix = "/port-runner.log";
    } else {
        base = "/tmp";
        suffix = "/port-runner.log";
    }

    size_t base_len = strlen(base);
    while (base_len > 1u && base[base_len - 1u] == '/') {
        --base_len;
    }
    if (base_len == 1u && base[0] == '/') {
        base_len = 0u;
    }
    if (base_len > ASPF_IOS_MAX_STR_LEN) {
        base_len = ASPF_IOS_MAX_STR_LEN;
    }
    char joined[ASPF_IOS_MAX_STR_LEN + 1];
    int written = snprintf(joined, sizeof(joined), "%.*s%s", (int)base_len, base, suffix);
    if (written <= 0) {
        return;
    }
    uint64_t out_len = (uint64_t)written;
    if (out_len > ASPF_IOS_MAX_STR_LEN) {
        out_len = ASPF_IOS_MAX_STR_LEN;
    }
    aspf_ios_publish_once_str(&g_ios_log_path, (const uint8_t *)joined, out_len, 1);
}

const uint8_t *aspf_ios_get_log_path(void) {
    return (const uint8_t *)atomic_load_explicit(&g_ios_log_path, memory_order_acquire);
}

int64_t aspf_ios_read_cstr(uint64_t cstr_raw, uint8_t *out, uint64_t cap) {
    if (cstr_raw == 0) {
        return 0;
    }
    if (cap > 0 && out == NULL) {
        return -1;
    }
    const char *src = (const char *)(uintptr_t)cstr_raw;
    uint64_t limit = (cap < (uint64_t)ASPF_IOS_MAX_STR_LEN) ? cap : (uint64_t)ASPF_IOS_MAX_STR_LEN;
    uint64_t n = 0;
    while (n < limit && src[n] != '\0') {
        ++n;
    }
    if (n > 0) {
        memcpy(out, src, (size_t)n);
    }
    return (int64_t)n;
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

static int aspf_ios_is_ascii_ws(char c) {
    return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

static int aspf_ios_is_valid_utf8(const uint8_t *s, size_t len) {
    size_t i = 0;
    while (i < len) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) {
            i += 1u;
        } else if ((b0 & 0xE0u) == 0xC0u) {
            if (i + 1u >= len || (s[i + 1u] & 0xC0u) != 0x80u) { return 0; }
            uint32_t cp = ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)(s[i + 1u] & 0x3Fu);
            if (cp < 0x80u) { return 0; }
            i += 2u;
        } else if ((b0 & 0xF0u) == 0xE0u) {
            if (i + 2u >= len || (s[i + 1u] & 0xC0u) != 0x80u || (s[i + 2u] & 0xC0u) != 0x80u) { return 0; }
            uint32_t cp = ((uint32_t)(b0 & 0x0Fu) << 12)
                        | ((uint32_t)(s[i + 1u] & 0x3Fu) << 6)
                        | (uint32_t)(s[i + 2u] & 0x3Fu);
            if (cp < 0x800u || (cp >= 0xD800u && cp <= 0xDFFFu)) { return 0; }
            i += 3u;
        } else if ((b0 & 0xF8u) == 0xF0u) {
            if (i + 3u >= len || (s[i + 1u] & 0xC0u) != 0x80u
                || (s[i + 2u] & 0xC0u) != 0x80u || (s[i + 3u] & 0xC0u) != 0x80u) { return 0; }
            uint32_t cp = ((uint32_t)(b0 & 0x07u) << 18)
                        | ((uint32_t)(s[i + 1u] & 0x3Fu) << 12)
                        | ((uint32_t)(s[i + 2u] & 0x3Fu) << 6)
                        | (uint32_t)(s[i + 3u] & 0x3Fu);
            if (cp < 0x10000u || cp > 0x10FFFFu) { return 0; }
            i += 4u;
        } else {
            return 0;
        }
    }
    return 1;
}

static int aspf_ios_cmp_saot_entry(const void *pa, const void *pb) {
    const struct aspf_ios_saot_entry *a = (const struct aspf_ios_saot_entry *)pa;
    const struct aspf_ios_saot_entry *b = (const struct aspf_ios_saot_entry *)pb;
    if (a->rva < b->rva) { return -1; }
    if (a->rva > b->rva) { return 1; }
    if (a->code_offset < b->code_offset) { return -1; }
    if (a->code_offset > b->code_offset) { return 1; }
    if (a->flags < b->flags) { return -1; }
    if (a->flags > b->flags) { return 1; }
    return 0;
}

int32_t aspf_ios_register_static_aot(
    uint64_t module_name_raw,
    uint64_t code_base,
    uint64_t entries_raw,
    uint64_t entry_count
) {
    if (module_name_raw == 0 || code_base == 0 || entries_raw == 0 || entry_count == 0) {
        return 0;
    }
    if (entry_count > (uint64_t)ASPF_IOS_SAOT_MAX_ENTRIES) {
        return 0;
    }
    size_t count = (size_t)entry_count;
    if (count > SIZE_MAX / sizeof(struct aspf_ios_saot_entry)) {
        return 0;
    }

    const char *raw_name = (const char *)(uintptr_t)module_name_raw;
    size_t raw_len = 0;
    while (raw_len < ASPF_IOS_MAX_STR_LEN && raw_name[raw_len] != '\0') {
        ++raw_len;
    }
    if (raw_len == ASPF_IOS_MAX_STR_LEN && raw_name[raw_len] != '\0') {
        return 0;
    }
    size_t lo = 0;
    size_t hi = raw_len;
    while (lo < hi && aspf_ios_is_ascii_ws(raw_name[lo])) { ++lo; }
    while (hi > lo && aspf_ios_is_ascii_ws(raw_name[hi - 1u])) { --hi; }
    size_t name_len = hi - lo;
    if (name_len == 0 || !aspf_ios_is_valid_utf8((const uint8_t *)(raw_name + lo), name_len)) {
        return 0;
    }

    char *name_copy = (char *)malloc(name_len + 1u);
    if (name_copy == NULL) {
        return 0;
    }
    memcpy(name_copy, raw_name + lo, name_len);
    name_copy[name_len] = '\0';

    size_t bytes = count * sizeof(struct aspf_ios_saot_entry);
    struct aspf_ios_saot_entry *entries_copy = (struct aspf_ios_saot_entry *)malloc(bytes);
    if (entries_copy == NULL) {
        free(name_copy);
        return 0;
    }
    /* Copy raw bytes via memcpy so unaligned caller pointers stay well-defined. */
    memcpy(entries_copy, (const void *)(uintptr_t)entries_raw, bytes);
    if (count > 1u) {
        qsort(entries_copy, count, sizeof(struct aspf_ios_saot_entry), aspf_ios_cmp_saot_entry);
        size_t w = 1u;
        for (size_t r = 1u; r < count; ++r) {
            if (entries_copy[r].rva != entries_copy[w - 1u].rva) {
                entries_copy[w++] = entries_copy[r];
            }
        }
        count = w;
    }

    struct aspf_ios_saot_node *node =
        (struct aspf_ios_saot_node *)calloc(1u, sizeof(*node));
    if (node == NULL) {
        free(entries_copy);
        free(name_copy);
        return 0;
    }
    node->desc.v6.magic = ASPF_IOS_SAOT_MAGIC;
    node->desc.v6.version = ASPF_IOS_SAOT_VERSION_V7;
    node->desc.v6.code_base = (uintptr_t)code_base;
    node->desc.v6.entry_count = (uint32_t)count;
    node->desc.v6.entries = entries_copy;
    node->desc.v6.module_name = name_copy;
    node->desc.codegen_hash_lo = 0ULL;
    node->desc.codegen_hash_hi = 0ULL;
    node->owned_entries = entries_copy;
    node->owned_name = name_copy;

    uintptr_t head = atomic_load_explicit(&g_ios_saot_head, memory_order_acquire);
    do {
        node->next = (struct aspf_ios_saot_node *)head;
    } while (!atomic_compare_exchange_weak_explicit(
        &g_ios_saot_head, &head, (uintptr_t)node,
        memory_order_release, memory_order_acquire));

    port_static_aot_register_desc(&node->desc);
    return 1;
}
