// SPDX-License-Identifier: MIT OR Apache-2.0
// Native macOS-only `dlopen("/usr/lib/libcups.2.dylib", RTLD_LAZY | RTLD_LOCAL)`
// printer discovery bridge for `WAVE_OP_CUPS_PRINT_OP` (`0x1902`).
// Never linked directly against `libcups` (`otool -L` stays libcups-free).
// On iOS (`TARGET_OS_IPHONE`) and non-Apple targets, returns honest
// `ASPF_CUPS_UNAVAILABLE` (`-38`).
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "cups_bridge.h"

#include <stdbool.h>
#include <stddef.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)

#include <dlfcn.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>

enum {
    ASPF_CUPS_MAX_IO = 4 * 1024 * 1024,
    ASPF_CUPS_MAX_DESTS = 4096
};

typedef struct {
    char *name;
    char *value;
} AspfCupsOption;

typedef struct {
    char *name;
    char *instance;
    int is_default;
    int num_options;
    AspfCupsOption *options;
} AspfCupsDest;

typedef int (*AspfCupsGetDestsFn)(AspfCupsDest **dests);
typedef void (*AspfCupsFreeDestsFn)(int num_dests, AspfCupsDest *dests);
typedef const char *(*AspfCupsGetOptionFn)(const char *name, int num_options, const AspfCupsOption *options);

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
    bool err;
} AspfCupsBuf;

static bool cups_buf_grow(AspfCupsBuf *b, size_t add) {
    if (b->err || add > ASPF_CUPS_MAX_IO || b->len > ASPF_CUPS_MAX_IO - add) {
        b->err = true;
        return false;
    }
    size_t need = b->len + add;
    if (need <= b->cap) {
        return true;
    }
    size_t nc = b->cap ? b->cap : 256u;
    while (nc < need) {
        nc = nc > (ASPF_CUPS_MAX_IO / 2u) ? (size_t)ASPF_CUPS_MAX_IO : nc * 2u;
    }
    uint8_t *p = (uint8_t *)realloc(b->data, nc);
    if (!p) {
        b->err = true;
        return false;
    }
    b->data = p;
    b->cap = nc;
    return true;
}

static void cups_buf_put(AspfCupsBuf *b, const void *src, size_t n) {
    if (n > 0u && cups_buf_grow(b, n)) {
        memcpy(b->data + b->len, src, n);
        b->len += n;
    }
}

static void cups_buf_u8(AspfCupsBuf *b, uint8_t v) {
    cups_buf_put(b, &v, 1u);
}

static void cups_buf_u32(AspfCupsBuf *b, uint32_t v) {
    cups_buf_put(b, &v, 4u);
}

static void cups_buf_lp_str(AspfCupsBuf *b, const char *s) {
    size_t n = s ? strlen(s) : 0u;
    if (n > UINT32_MAX) {
        b->err = true;
        return;
    }
    cups_buf_u32(b, (uint32_t)n);
    cups_buf_put(b, s, n);
}

static bool cups_parse_u32_decimal(const char *s, uint32_t *out) {
    if (!s || s[0] < '0' || s[0] > '9') {
        return false;
    }
    uint64_t acc = 0u;
    for (const char *p = s; *p != '\0'; p++) {
        if (*p < '0' || *p > '9') {
            return false;
        }
        acc = acc * 10u + (uint64_t)(*p - '0');
        if (acc > UINT32_MAX) {
            return false;
        }
    }
    *out = (uint32_t)acc;
    return true;
}

static int32_t cups_list_printers(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep_u64) {
    void *lib = dlopen("/usr/lib/libcups.2.dylib", RTLD_LAZY | RTLD_LOCAL);
    if (!lib) {
        return ASPF_CUPS_UNAVAILABLE;
    }
    void *s_get = dlsym(lib, "cupsGetDests");
    void *s_free = dlsym(lib, "cupsFreeDests");
    void *s_opt = dlsym(lib, "cupsGetOption");
    if (!s_get || !s_free || !s_opt) {
        dlclose(lib);
        return ASPF_CUPS_UNAVAILABLE;
    }
    AspfCupsGetDestsFn f_get = (AspfCupsGetDestsFn)(uintptr_t)s_get;
    AspfCupsFreeDestsFn f_free = (AspfCupsFreeDestsFn)(uintptr_t)s_free;
    AspfCupsGetOptionFn f_opt = (AspfCupsGetOptionFn)(uintptr_t)s_opt;

    AspfCupsBuf buf = { NULL, 0u, 0u, false };
    cups_buf_u32(&buf, 0u); // placeholder for kept count
    uint32_t kept = 0u;

    AspfCupsDest *dests = NULL;
    int count = f_get(&dests);
    if (count > 0 && dests != NULL) {
        for (int i = 0; i < count && kept < ASPF_CUPS_MAX_DESTS && !buf.err; i++) {
            const AspfCupsDest *d = &dests[i];
            if (!d->name) {
                continue;
            }
            const char *ptype_s = f_opt("printer-type", d->num_options, d->options);
            uint32_t ptype = 0u;
            if (ptype_s && cups_parse_u32_decimal(ptype_s, &ptype) && (ptype & 0x02000000u) != 0u) {
                continue; // skip scanner-only CUPS destinations
            }
            const char *comment = f_opt("printer-info", d->num_options, d->options);
            const char *location = f_opt("printer-location", d->num_options, d->options);
            size_t saved_len = buf.len;
            cups_buf_u8(&buf, d->is_default != 0 ? 1u : 0u);
            cups_buf_lp_str(&buf, d->name);
            cups_buf_lp_str(&buf, comment ? comment : "");
            cups_buf_lp_str(&buf, location ? location : "");
            if (buf.err) {
                buf.len = saved_len;
                buf.err = false;
                break;
            }
            kept++;
        }
        f_free(count, dests);
    }
    dlclose(lib);

    if (buf.err || buf.len < 4u) {
        free(buf.data);
        return ASPF_CUPS_UNAVAILABLE;
    }
    memcpy(buf.data, &kept, 4u);
    rep_u64[0] = (uint64_t)kept;
    rep_u64[4] = (uint64_t)buf.len;
    if (buf.len > (size_t)out_cap) {
        free(buf.data);
        return ASPF_CUPS_BUFFER_TOO_SMALL;
    }
    if (buf.len > 0u && out_buf != NULL) {
        memcpy(out_buf, buf.data, buf.len);
    }
    free(buf.data);
    return ASPF_CUPS_OK;
}

#endif // __APPLE__ && !TARGET_OS_IPHONE

int32_t aspf_runner_cups_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)a0;
    (void)a1;
    (void)a2;
    (void)a3;
    (void)a4;
    (void)a5;
    (void)a6;
    (void)a7;
    if (rep_u64 == NULL) {
        return ASPF_CUPS_INVALID_ARG;
    }
    for (int i = 0; i < 6; i++) {
        rep_u64[i] = 0u;
    }
    if ((in_len > 0u && in_buf == NULL) || (out_cap > 0u && out_buf == NULL)) {
        return ASPF_CUPS_INVALID_ARG;
    }
    if (subop != 0u) {
        return ASPF_CUPS_NOT_SUPPORTED;
    }
#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)
    return cups_list_printers(out_buf, out_cap, rep_u64);
#else
    (void)out_buf;
    (void)out_cap;
    return ASPF_CUPS_UNAVAILABLE;
#endif
}
