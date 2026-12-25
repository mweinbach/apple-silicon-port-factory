/* SPDX-License-Identifier: MIT OR Apache-2.0
 * Optional POSIX dlopen shim for libdxcompiler.dylib (IDxcCompiler3).
 * Pure C11 with zero Metal, Cocoa, or Objective-C imports.
 */
#define _POSIX_C_SOURCE 200809L

#include "dxc_bridge.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && TARGET_OS_IPHONE
#define ASPF_DXC_SUPPORTED 0
#else
#define ASPF_DXC_SUPPORTED 1
#include <dlfcn.h>
#include <pthread.h>
#endif

#define ASPF_DXC_MAX_SLOTS 8u
#define ASPF_DXC_MAX_PATH  4096u
#define ASPF_DXC_MAX_ARGS  128u
#define ASPF_DXC_SLOT_MASK 0x00FFFFFFu

#define ASPF_DXC_CP_UTF8    65001u
#define ASPF_DXC_OUT_ERRORS 2u
#define ASPF_DXC_E_FAIL     ((int32_t)0x80004005u)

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

static void set_heap_buf(const uint8_t *src, size_t len, uint64_t *out_ptr, uint64_t *out_len) {
    if (out_ptr != NULL) {
        *out_ptr = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (src == NULL || len == 0u || out_ptr == NULL || out_len == NULL) {
        return;
    }
    uint8_t *copy = (uint8_t *)malloc(len);
    if (copy == NULL) {
        return;
    }
    memcpy(copy, src, len);
    *out_ptr = (uint64_t)(uintptr_t)copy;
    *out_len = (uint64_t)len;
}

static void set_heap_cstr(const char *msg, uint64_t *out_ptr, uint64_t *out_len) {
    if (msg == NULL) {
        set_heap_buf(NULL, 0u, out_ptr, out_len);
        return;
    }
    set_heap_buf((const uint8_t *)msg, strlen(msg), out_ptr, out_len);
}

uint64_t aspf_dxc_take_buf(
    uint64_t buf_ptr,
    uint64_t buf_len,
    uint8_t *dst,
    uint64_t dst_cap) {
    if (buf_ptr == 0u) {
        return 0u;
    }
    uint8_t *src = (uint8_t *)(uintptr_t)buf_ptr;
    uint64_t copied = 0u;
    if (dst != NULL && dst_cap > 0u && buf_len > 0u) {
        copied = buf_len < dst_cap ? buf_len : dst_cap;
        memcpy(dst, src, (size_t)copied);
    }
    free(src);
    return copied;
}

#if !ASPF_DXC_SUPPORTED

uint64_t aspf_dxc_dlopen(
    const uint8_t *path_bytes,
    uint64_t path_len,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len) {
    (void)path_bytes;
    (void)path_len;
    write_err("optional libdxcompiler.dylib is unavailable on this platform", err_buf, err_cap, out_err_len);
    return 0u;
}

int32_t aspf_dxc_dlclose(uint64_t raw_handle) {
    (void)raw_handle;
    return -1;
}

int32_t aspf_dxc_compile_utf8(
    uint64_t raw_handle,
    const uint8_t *source_bytes,
    uint64_t source_len,
    const uint8_t *args_buf,
    uint64_t args_len,
    uint32_t arg_count,
    int32_t *out_compile_hr,
    uint64_t *out_bc_ptr,
    uint64_t *out_bc_len,
    uint64_t *out_diag_ptr,
    uint64_t *out_diag_len) {
    (void)raw_handle;
    (void)source_bytes;
    (void)source_len;
    (void)args_buf;
    (void)args_len;
    (void)arg_count;
    if (out_compile_hr != NULL) {
        *out_compile_hr = ASPF_DXC_E_FAIL;
    }
    set_heap_buf(NULL, 0u, out_bc_ptr, out_bc_len);
    set_heap_cstr("optional libdxcompiler.dylib is unavailable on this platform", out_diag_ptr, out_diag_len);
    return -1;
}

#else /* ASPF_DXC_SUPPORTED */

typedef struct aspf_guid {
    uint32_t data1;
    uint16_t data2;
    uint16_t data3;
    uint8_t data4[8];
} aspf_guid_t;

typedef struct aspf_dxc_buffer {
    const void *ptr;
    size_t size;
    uint32_t encoding;
} aspf_dxc_buffer_t;

typedef int32_t (*aspf_dxc_create_fn_t)(const aspf_guid_t *, const aspf_guid_t *, void **);

typedef struct aspf_idxc_compiler3_vtbl {
    void *qi;
    uint32_t (*add_ref)(void *);
    uint32_t (*release)(void *);
    int32_t (*compile)(
        void *self,
        const aspf_dxc_buffer_t *source,
        const int32_t *const *arguments,
        uint32_t arg_count,
        void *include_handler,
        const aspf_guid_t *riid,
        void **result);
} aspf_idxc_compiler3_vtbl_t;

typedef struct aspf_idxc_result_vtbl {
    void *qi;
    uint32_t (*add_ref)(void *);
    uint32_t (*release)(void *);
    int32_t (*get_status)(void *self, int32_t *status);
    int32_t (*get_result)(void *self, void **blob);
    int32_t (*get_error_buffer)(void *self, void **blob);
    bool (*has_output)(void *self, uint32_t kind);
    int32_t (*get_output)(void *self, uint32_t kind, const aspf_guid_t *iid, void **out, void **name);
} aspf_idxc_result_vtbl_t;

typedef struct aspf_idxc_blob_vtbl {
    void *qi;
    uint32_t (*add_ref)(void *);
    uint32_t (*release)(void *);
    void *(*get_buffer_pointer)(void *self);
    size_t (*get_buffer_size)(void *self);
} aspf_idxc_blob_vtbl_t;

typedef struct aspf_idxc_blob_utf8_vtbl {
    void *qi;
    uint32_t (*add_ref)(void *);
    uint32_t (*release)(void *);
    void *(*get_buffer_pointer)(void *self);
    size_t (*get_buffer_size)(void *self);
    void *get_encoding;
    const uint8_t *(*get_string_pointer)(void *self);
    size_t (*get_string_length)(void *self);
} aspf_idxc_blob_utf8_vtbl_t;

/* 73e22d93-e6ce-47f3-b5bf-f0664f39c1b0 */
static const aspf_guid_t k_clsid_dxc_compiler = {
    0x73e22d93u, 0xe6ceu, 0x47f3u, {0xb5u, 0xbfu, 0xf0u, 0x66u, 0x4fu, 0x39u, 0xc1u, 0xb0u}
};
/* 228b4687-5a6a-4730-900c-9702b2203f54 */
static const aspf_guid_t k_iid_idxc_compiler3 = {
    0x228b4687u, 0x5a6au, 0x4730u, {0x90u, 0x0cu, 0x97u, 0x02u, 0xb2u, 0x20u, 0x3fu, 0x54u}
};
/* 58346cda-dde7-4497-9461-6f87af5e0659 */
static const aspf_guid_t k_iid_idxc_result = {
    0x58346cdau, 0xdde7u, 0x4497u, {0x94u, 0x61u, 0x6fu, 0x87u, 0xafu, 0x5eu, 0x06u, 0x59u}
};
/* 3da636c9-ba71-4024-a301-30cbf125305b */
static const aspf_guid_t k_iid_idxc_blob_utf8 = {
    0x3da636c9u, 0xba71u, 0x4024u, {0xa3u, 0x01u, 0x30u, 0xcbu, 0xf1u, 0x25u, 0x30u, 0x5bu}
};

typedef struct aspf_dxc_slot {
    void *dl_handle;
    aspf_dxc_create_fn_t create_fn;
    uint32_t generation;
    bool live;
} aspf_dxc_slot_t;

static pthread_mutex_t g_dxc_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_dxc_compile_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_dxc_slot_t g_dxc_slots[ASPF_DXC_MAX_SLOTS];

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

static bool decode_handle(uint64_t raw, uint32_t *out_idx, uint32_t *out_gen) {
    uint32_t low = (uint32_t)(raw & (uint64_t)ASPF_DXC_SLOT_MASK);
    uint32_t gen = (uint32_t)(raw >> 24);
    if (low == 0u || gen == 0u) {
        return false;
    }
    uint32_t idx = low - 1u;
    if (idx >= ASPF_DXC_MAX_SLOTS) {
        return false;
    }
    *out_idx = idx;
    *out_gen = gen;
    return true;
}

static int32_t *utf8_to_utf32_z(const uint8_t *s, size_t len) {
    int32_t *out = (int32_t *)malloc((len + 1u) * sizeof(int32_t));
    if (out == NULL) {
        return NULL;
    }
    size_t i = 0u;
    size_t o = 0u;
    while (i < len) {
        uint8_t c = s[i];
        uint32_t cp = 0xFFFDu;
        if (c < 0x80u) {
            cp = c;
            i += 1u;
        } else if ((c & 0xE0u) == 0xC0u && i + 1u < len) {
            uint8_t c1 = s[i + 1u];
            if ((c1 & 0xC0u) == 0x80u) {
                cp = ((uint32_t)(c & 0x1Fu) << 6) | (uint32_t)(c1 & 0x3Fu);
                if (cp < 0x80u) {
                    cp = 0xFFFDu;
                }
                i += 2u;
            } else {
                i += 1u;
            }
        } else if ((c & 0xF0u) == 0xE0u && i + 2u < len) {
            uint8_t c1 = s[i + 1u];
            uint8_t c2 = s[i + 2u];
            if ((c1 & 0xC0u) == 0x80u && (c2 & 0xC0u) == 0x80u) {
                cp = ((uint32_t)(c & 0x0Fu) << 12) | ((uint32_t)(c1 & 0x3Fu) << 6) | (uint32_t)(c2 & 0x3Fu);
                if (cp < 0x800u || (cp >= 0xD800u && cp <= 0xDFFFu)) {
                    cp = 0xFFFDu;
                }
                i += 3u;
            } else {
                i += 1u;
            }
        } else if ((c & 0xF8u) == 0xF0u && i + 3u < len) {
            uint8_t c1 = s[i + 1u];
            uint8_t c2 = s[i + 2u];
            uint8_t c3 = s[i + 3u];
            if ((c1 & 0xC0u) == 0x80u && (c2 & 0xC0u) == 0x80u && (c3 & 0xC0u) == 0x80u) {
                cp = ((uint32_t)(c & 0x07u) << 18) | ((uint32_t)(c1 & 0x3Fu) << 12)
                   | ((uint32_t)(c2 & 0x3Fu) << 6) | (uint32_t)(c3 & 0x3Fu);
                if (cp < 0x10000u || cp > 0x10FFFFu) {
                    cp = 0xFFFDu;
                }
                i += 4u;
            } else {
                i += 1u;
            }
        } else {
            i += 1u;
        }
        out[o++] = (int32_t)cp;
    }
    out[o] = 0;
    return out;
}

static void read_dxc_diag(
    void *result,
    const aspf_idxc_result_vtbl_t *rv,
    uint64_t *out_diag_ptr,
    uint64_t *out_diag_len) {
    void *utf8_blob = NULL;
    if (rv->has_output(result, ASPF_DXC_OUT_ERRORS)) {
        int32_t hr = rv->get_output(result, ASPF_DXC_OUT_ERRORS, &k_iid_idxc_blob_utf8, &utf8_blob, NULL);
        if (hr >= 0 && utf8_blob != NULL) {
            const aspf_idxc_blob_utf8_vtbl_t *bv = *(const aspf_idxc_blob_utf8_vtbl_t *const *)utf8_blob;
            const uint8_t *p = bv->get_string_pointer(utf8_blob);
            size_t n = bv->get_string_length(utf8_blob);
            if (p != NULL && n > 0u) {
                set_heap_buf(p, n, out_diag_ptr, out_diag_len);
            }
            bv->release(utf8_blob);
            return;
        }
    }
    void *err_blob = NULL;
    if (rv->get_error_buffer(result, &err_blob) >= 0 && err_blob != NULL) {
        const aspf_idxc_blob_vtbl_t *bv = *(const aspf_idxc_blob_vtbl_t *const *)err_blob;
        const uint8_t *p = (const uint8_t *)bv->get_buffer_pointer(err_blob);
        size_t n = bv->get_buffer_size(err_blob);
        if (p != NULL) {
            while (n > 0u && p[n - 1u] == 0u) {
                n -= 1u;
            }
            if (n > 0u) {
                set_heap_buf(p, n, out_diag_ptr, out_diag_len);
            }
        }
        bv->release(err_blob);
    }
}

uint64_t aspf_dxc_dlopen(
    const uint8_t *path_bytes,
    uint64_t path_len,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len) {
    char cpath[ASPF_DXC_MAX_PATH];
    if (!copy_cstr(path_bytes, path_len, cpath, sizeof(cpath))) {
        write_err("invalid DXC dylib path", err_buf, err_cap, out_err_len);
        return 0u;
    }
    void *h = dlopen(cpath, RTLD_NOW | RTLD_LOCAL);
    if (h == NULL) {
        const char *e = dlerror();
        write_err(e != NULL ? e : "dlopen failed", err_buf, err_cap, out_err_len);
        return 0u;
    }
    void *sym = dlsym(h, "DxcCreateInstance");
    if (sym == NULL) {
        dlclose(h);
        write_err("missing DxcCreateInstance symbol", err_buf, err_cap, out_err_len);
        return 0u;
    }
    aspf_dxc_create_fn_t create_fn = NULL;
    memcpy(&create_fn, &sym, sizeof(create_fn));

    pthread_mutex_lock(&g_dxc_mu);
    uint64_t handle = 0u;
    for (uint32_t i = 0u; i < ASPF_DXC_MAX_SLOTS; i++) {
        if (!g_dxc_slots[i].live) {
            uint32_t gen = g_dxc_slots[i].generation + 1u;
            if (gen == 0u) {
                gen = 1u;
            }
            g_dxc_slots[i].dl_handle = h;
            g_dxc_slots[i].create_fn = create_fn;
            g_dxc_slots[i].generation = gen;
            g_dxc_slots[i].live = true;
            handle = (((uint64_t)gen) << 24) | ((uint64_t)(i + 1u));
            break;
        }
    }
    pthread_mutex_unlock(&g_dxc_mu);

    if (handle == 0u) {
        dlclose(h);
        write_err("too many open DXC handles", err_buf, err_cap, out_err_len);
        return 0u;
    }
    if (out_err_len != NULL) {
        *out_err_len = 0u;
    }
    return handle;
}

int32_t aspf_dxc_dlclose(uint64_t raw_handle) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen)) {
        return -1;
    }
    void *h = NULL;
    pthread_mutex_lock(&g_dxc_compile_mu);
    pthread_mutex_lock(&g_dxc_mu);
    if (g_dxc_slots[idx].live && g_dxc_slots[idx].generation == gen) {
        h = g_dxc_slots[idx].dl_handle;
        g_dxc_slots[idx].dl_handle = NULL;
        g_dxc_slots[idx].create_fn = NULL;
        g_dxc_slots[idx].live = false;
    }
    pthread_mutex_unlock(&g_dxc_mu);
    pthread_mutex_unlock(&g_dxc_compile_mu);
    if (h == NULL) {
        return -1;
    }
    return dlclose(h) == 0 ? 0 : -1;
}

int32_t aspf_dxc_compile_utf8(
    uint64_t raw_handle,
    const uint8_t *source_bytes,
    uint64_t source_len,
    const uint8_t *args_buf,
    uint64_t args_len,
    uint32_t arg_count,
    int32_t *out_compile_hr,
    uint64_t *out_bc_ptr,
    uint64_t *out_bc_len,
    uint64_t *out_diag_ptr,
    uint64_t *out_diag_len) {
    if (out_compile_hr != NULL) {
        *out_compile_hr = ASPF_DXC_E_FAIL;
    }
    set_heap_buf(NULL, 0u, out_bc_ptr, out_bc_len);
    set_heap_buf(NULL, 0u, out_diag_ptr, out_diag_len);

    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, &idx, &gen) || arg_count > ASPF_DXC_MAX_ARGS) {
        set_heap_cstr("invalid DXC handle or argument count", out_diag_ptr, out_diag_len);
        return -1;
    }
    if (source_len > 0u && source_bytes == NULL) {
        set_heap_cstr("null HLSL source buffer", out_diag_ptr, out_diag_len);
        return -1;
    }

    int32_t *wide_args[ASPF_DXC_MAX_ARGS];
    const int32_t *arg_ptrs[ASPF_DXC_MAX_ARGS];
    uint32_t built = 0u;
    uint64_t pos = 0u;
    bool parse_ok = true;
    for (uint32_t i = 0u; i < arg_count; i++) {
        if (args_buf == NULL || pos >= args_len) {
            parse_ok = false;
            break;
        }
        const uint8_t *nul = (const uint8_t *)memchr(args_buf + pos, 0, (size_t)(args_len - pos));
        if (nul == NULL) {
            parse_ok = false;
            break;
        }
        size_t slen = (size_t)(nul - (args_buf + pos));
        int32_t *w = utf8_to_utf32_z(args_buf + pos, slen);
        if (w == NULL) {
            parse_ok = false;
            break;
        }
        wide_args[built] = w;
        arg_ptrs[built] = w;
        built += 1u;
        pos = (uint64_t)(nul - args_buf) + 1u;
    }
    if (!parse_ok) {
        for (uint32_t i = 0u; i < built; i++) {
            free(wide_args[i]);
        }
        set_heap_cstr("malformed DXC argument buffer", out_diag_ptr, out_diag_len);
        return -1;
    }

    pthread_mutex_lock(&g_dxc_compile_mu);
    pthread_mutex_lock(&g_dxc_mu);
    aspf_dxc_create_fn_t create_fn = NULL;
    if (g_dxc_slots[idx].live && g_dxc_slots[idx].generation == gen) {
        create_fn = g_dxc_slots[idx].create_fn;
    }
    pthread_mutex_unlock(&g_dxc_mu);

    int32_t rc = -1;
    if (create_fn == NULL) {
        set_heap_cstr("DXC handle closed", out_diag_ptr, out_diag_len);
    } else {
        void *compiler = NULL;
        int32_t hr = create_fn(&k_clsid_dxc_compiler, &k_iid_idxc_compiler3, &compiler);
        if (hr < 0 || compiler == NULL) {
            set_heap_cstr("DxcCreateInstance(DxcCompiler) failed", out_diag_ptr, out_diag_len);
        } else {
            const aspf_idxc_compiler3_vtbl_t *cv = *(const aspf_idxc_compiler3_vtbl_t *const *)compiler;
            aspf_dxc_buffer_t buf;
            buf.ptr = source_bytes;
            buf.size = (size_t)source_len;
            buf.encoding = ASPF_DXC_CP_UTF8;
            void *result = NULL;
            hr = cv->compile(compiler, &buf, arg_count > 0u ? arg_ptrs : NULL, arg_count, NULL, &k_iid_idxc_result, &result);
            if (hr < 0 || result == NULL) {
                set_heap_cstr("IDxcCompiler3::Compile failed", out_diag_ptr, out_diag_len);
            } else {
                const aspf_idxc_result_vtbl_t *rv = *(const aspf_idxc_result_vtbl_t *const *)result;
                int32_t status = ASPF_DXC_E_FAIL;
                (void)rv->get_status(result, &status);
                if (out_compile_hr != NULL) {
                    *out_compile_hr = status;
                }
                read_dxc_diag(result, rv, out_diag_ptr, out_diag_len);
                if (status >= 0) {
                    void *obj = NULL;
                    int32_t rhr = rv->get_result(result, &obj);
                    if (rhr >= 0 && obj != NULL) {
                        const aspf_idxc_blob_vtbl_t *bv = *(const aspf_idxc_blob_vtbl_t *const *)obj;
                        const uint8_t *p = (const uint8_t *)bv->get_buffer_pointer(obj);
                        size_t n = bv->get_buffer_size(obj);
                        set_heap_buf(p, n, out_bc_ptr, out_bc_len);
                        bv->release(obj);
                    }
                }
                rv->release(result);
                rc = 0;
            }
            cv->release(compiler);
        }
    }
    pthread_mutex_unlock(&g_dxc_compile_mu);

    for (uint32_t i = 0u; i < built; i++) {
        free(wide_args[i]);
    }
    return rc;
}

#endif /* ASPF_DXC_SUPPORTED */
