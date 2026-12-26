// SPDX-License-Identifier: MIT OR Apache-2.0
// Native SQLite3 C bridge for `WAVE_OP_SQLITE_OP` (`0x1802`), backed by Apple's
// built-in `/usr/lib/libsqlite3.dylib` (macOS and iOS).
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "sqlite_bridge.h"

#if !defined(__APPLE__)
uint64_t aspf_runner_sqlite_push_guest_cb(aspf_sqlite_guest_cb_fn fn, uint64_t ctx_h) {
    (void)fn; (void)ctx_h; return 0;
}
void aspf_runner_sqlite_pop_guest_cb(uint64_t token) { (void)token; }
int32_t aspf_runner_sqlite_dispatch(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)subop; (void)a0; (void)a1; (void)a2; (void)a3; (void)a4; (void)a5; (void)a6; (void)a7;
    (void)in_buf; (void)in_len; (void)out_buf; (void)out_cap;
    if (rep_u64) { for (int i = 0; i < 6; i++) rep_u64[i] = 0; }
    return ASPF_SQ_NOT_SUPPORTED;
}
#else

#include <dlfcn.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

extern int sqlite3_libversion_number(void);

enum {
    SQ_SLAB_CAP = 16384,
    SQ_REV_CAP = 32768,
    SQ_SYM_CAP = 1024,
    SQ_CB_STACK_MAX = 64,
    SQ_MAX_IO = 16 * 1024 * 1024
};

#define SQ_SLAB_MASK  UINT64_C(0xFFFFFF0000000000)
#define SQ_SLAB_MAGIC UINT64_C(0x00005B0000000000)
#define FN(T, p) ((T)(uintptr_t)(p))
#define SQ_GUEST_PTR_TYPE "win64.sqlite3.guest-pointer"
#define SQ_TRANSIENT ((void (*)(void *))(intptr_t)-1)

enum {
    STAG_NONE = 0,
    STAG_DB = 1,
    STAG_STMT = 2,
    STAG_BLOB = 3,
    STAG_BACKUP = 4,
    STAG_MUTEX_OWNED = 5,
    STAG_MUTEX_BORROWED = 6,
    STAG_STR = 7,
    STAG_VAL_DUP = 8,
    STAG_VAL_BORROWED = 9,
    STAG_CTX = 10,
    STAG_VINFO = 11,
    STAG_VFS_BRIDGE = 12,
    STAG_VFS_BUILTIN = 13
};

typedef struct {
    void *ptr;
    uint64_t owner;
    uint32_t gen;
    uint8_t tag;
    uint8_t live;
} SqSlot;

typedef struct { uintptr_t ptr; uint64_t handle; uint8_t st; } SqRev; // 0=empty,1=live,2=tomb
typedef struct { char name[64]; void *addr; uint8_t st; } SqSym;
typedef struct { aspf_sqlite_guest_cb_fn fn; uint64_t ctx_h; } CbFrame;

static pthread_mutex_t g_sym_mu = PTHREAD_MUTEX_INITIALIZER;
static void *g_sq_dl = NULL;
static int g_sq_inited = 0;
static SqSym g_syms[SQ_SYM_CAP];

static pthread_mutex_t g_slab_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_dir_mu = PTHREAD_MUTEX_INITIALIZER;
static char *g_data_dir = NULL;
static char *g_temp_dir = NULL;
static SqSlot g_slab[SQ_SLAB_CAP];
static uint32_t g_slab_next = 1;
static SqRev g_rev[SQ_REV_CAP];
static uint32_t g_rev_tombs = 0;

static _Thread_local CbFrame g_cb_stk[SQ_CB_STACK_MAX];
static _Thread_local uint32_t g_cb_depth = 0;
static _Thread_local uint8_t *g_spill_buf = NULL;
static _Thread_local uint32_t g_spill_len = 0;
static _Thread_local uint64_t g_spill_seq = 0;

static uint32_t rd_u32_at(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t rd_u64_at(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static double bits_f64(uint64_t b) { double d; memcpy(&d, &b, 8); return d; }
static uint64_t f64_bits(double d) { uint64_t b; memcpy(&b, &d, 8); return b; }

static void sq_ensure_init(void) {
    if (__builtin_expect(g_sq_inited, 1)) return;
    pthread_mutex_lock(&g_sym_mu);
    if (!g_sq_inited) {
        (void)sqlite3_libversion_number();
        g_sq_dl = dlopen("/usr/lib/libsqlite3.dylib", RTLD_LAZY | RTLD_LOCAL);
        if (!g_sq_dl) g_sq_dl = RTLD_DEFAULT;
        g_sq_inited = 1;
    }
    pthread_mutex_unlock(&g_sym_mu);
}

static uint32_t hash_str(const char *s) {
    uint32_t h = 2166136261u;
    while (*s) { h ^= (uint8_t)*s++; h *= 16777619u; }
    return h;
}

static void *sq_sym(const char *name) {
    if (!name || !name[0]) return NULL;
    size_t n = strlen(name);
    if (n >= sizeof(g_syms[0].name)) return NULL;
    sq_ensure_init();
    uint32_t mask = SQ_SYM_CAP - 1u;
    uint32_t idx = hash_str(name) & mask;
    pthread_mutex_lock(&g_sym_mu);
    for (uint32_t i = 0; i < SQ_SYM_CAP; i++) {
        SqSym *sl = &g_syms[(idx + i) & mask];
        if (sl->st == 0) {
            void *p = dlsym(g_sq_dl, name);
            if (!p && g_sq_dl != RTLD_DEFAULT) p = dlsym(RTLD_DEFAULT, name);
            memcpy(sl->name, name, n + 1);
            sl->addr = p; sl->st = p ? 1 : 2;
            pthread_mutex_unlock(&g_sym_mu);
            return p;
        }
        if (strcmp(sl->name, name) == 0) {
            void *p = sl->addr;
            pthread_mutex_unlock(&g_sym_mu);
            return p;
        }
    }
    pthread_mutex_unlock(&g_sym_mu);
    return dlsym(g_sq_dl, name);
}

// ---- Generational handle slab (8-byte aligned handles, mutex released before SQLite) ----

static bool rev_tracked(uint8_t tag) {
    return tag == STAG_DB || tag == STAG_STMT || tag == STAG_MUTEX_BORROWED
        || tag == STAG_VFS_BUILTIN || tag == STAG_VFS_BRIDGE || tag == STAG_VAL_BORROWED;
}

static void rev_rehash_locked(void) {
    static SqRev tmp[SQ_REV_CAP];
    memcpy(tmp, g_rev, sizeof(tmp));
    memset(g_rev, 0, sizeof(g_rev));
    g_rev_tombs = 0;
    uint32_t mask = SQ_REV_CAP - 1u;
    for (uint32_t i = 0; i < SQ_REV_CAP; i++) {
        if (tmp[i].st != 1) continue;
        uint32_t idx = (uint32_t)((tmp[i].ptr * UINT64_C(11400714819323198485)) >> 49) & mask;
        for (uint32_t j = 0; j < SQ_REV_CAP; j++) {
            SqRev *r = &g_rev[(idx + j) & mask];
            if (r->st == 0) { *r = tmp[i]; break; }
        }
    }
}

static void rev_put_locked(void *ptr, uint64_t h) {
    if (!ptr || !h) return;
    if (g_rev_tombs > SQ_REV_CAP / 4u) rev_rehash_locked();
    uint32_t mask = SQ_REV_CAP - 1u;
    uint32_t idx = (uint32_t)(((uintptr_t)ptr * UINT64_C(11400714819323198485)) >> 49) & mask;
    SqRev *tomb = NULL;
    for (uint32_t i = 0; i < SQ_REV_CAP; i++) {
        SqRev *r = &g_rev[(idx + i) & mask];
        if (r->st == 0) { if (tomb) { r = tomb; g_rev_tombs--; } r->ptr = (uintptr_t)ptr; r->handle = h; r->st = 1; return; }
        if (r->st == 2 && !tomb) { tomb = r; continue; }
        if (r->ptr == (uintptr_t)ptr) { r->handle = h; return; }
    }
}

static void rev_del_locked(void *ptr, uint64_t h) {
    if (!ptr) return;
    uint32_t mask = SQ_REV_CAP - 1u;
    uint32_t idx = (uint32_t)(((uintptr_t)ptr * UINT64_C(11400714819323198485)) >> 49) & mask;
    for (uint32_t i = 0; i < SQ_REV_CAP; i++) {
        SqRev *r = &g_rev[(idx + i) & mask];
        if (r->st == 0) return;
        if (r->st == 1 && r->ptr == (uintptr_t)ptr && r->handle == h) { r->st = 2; g_rev_tombs++; return; }
    }
}

static uint64_t slab_find_by_ptr(void *ptr) {
    if (!ptr) return 0;
    pthread_mutex_lock(&g_slab_mu);
    uint32_t mask = SQ_REV_CAP - 1u;
    uint32_t idx = (uint32_t)(((uintptr_t)ptr * UINT64_C(11400714819323198485)) >> 49) & mask;
    uint64_t out = 0;
    for (uint32_t i = 0; i < SQ_REV_CAP; i++) {
        SqRev *r = &g_rev[(idx + i) & mask];
        if (r->st == 0) break;
        if (r->st == 1 && r->ptr == (uintptr_t)ptr) { out = r->handle; break; }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return out;
}

static uint64_t slab_alloc(void *ptr, uint8_t tag, uint64_t owner) {
    if (!ptr) return 0;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0; i < SQ_SLAB_CAP - 1u; i++) {
        uint32_t idx = ((g_slab_next - 1u + i) % (SQ_SLAB_CAP - 1u)) + 1u;
        SqSlot *s = &g_slab[idx];
        if (!s->live) {
            if (s->gen == 0) s->gen = 1;
            s->ptr = ptr; s->tag = tag; s->owner = owner; s->live = 1;
            g_slab_next = (idx % (SQ_SLAB_CAP - 1u)) + 1u;
            uint64_t h = SQ_SLAB_MAGIC | ((uint64_t)(s->gen & 0x7FFFFFu) << 17) | ((uint64_t)idx << 3);
            if (rev_tracked(tag)) rev_put_locked(ptr, h);
            pthread_mutex_unlock(&g_slab_mu);
            return h;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return 0;
}

static uint64_t slab_intern(void *ptr, uint8_t tag, uint64_t owner) {
    if (!ptr) return 0;
    uint64_t ex = slab_find_by_ptr(ptr);
    if (ex != 0) return ex;
    return slab_alloc(ptr, tag, owner);
}

static bool slab_decode(uint64_t h, uint32_t *idx_out, uint32_t *gen_out) {
    if ((h & SQ_SLAB_MASK) != SQ_SLAB_MAGIC || (h & 7u) != 0) return false;
    uint32_t idx = (uint32_t)((h >> 3) & 0x3FFFu);
    uint32_t gen = (uint32_t)((h >> 17) & 0x7FFFFFu);
    if (idx == 0 || idx >= SQ_SLAB_CAP || gen == 0) return false;
    *idx_out = idx; *gen_out = gen; return true;
}

static void *slab_get(uint64_t h, uint8_t want_tag, bool *found_out) {
    if (found_out) *found_out = false;
    uint32_t idx, gen;
    if (!slab_decode(h, &idx, &gen)) return NULL;
    pthread_mutex_lock(&g_slab_mu);
    SqSlot *s = &g_slab[idx];
    void *p = NULL;
    if (s->live && (s->gen & 0x7FFFFFu) == gen && (want_tag == STAG_NONE || s->tag == want_tag)) {
        p = s->ptr;
        if (found_out) *found_out = true;
    }
    pthread_mutex_unlock(&g_slab_mu);
    return p;
}

static bool slab_is_val(uint64_t h, void **out) {
    bool ok = false;
    void *p = slab_get(h, STAG_VAL_DUP, &ok);
    if (!ok) p = slab_get(h, STAG_VAL_BORROWED, &ok);
    if (out) *out = p;
    return ok;
}

static bool slab_is_mutex(uint64_t h, void **out, bool *owned) {
    bool ok = false;
    void *p = slab_get(h, STAG_MUTEX_OWNED, &ok);
    if (ok) { if (out) *out = p; if (owned) *owned = true; return true; }
    p = slab_get(h, STAG_MUTEX_BORROWED, &ok);
    if (out) *out = p; if (owned) *owned = false;
    return ok;
}

static void slab_free(uint64_t h) {
    uint32_t idx, gen;
    if (!slab_decode(h, &idx, &gen)) return;
    pthread_mutex_lock(&g_slab_mu);
    SqSlot *s = &g_slab[idx];
    if (s->live && (s->gen & 0x7FFFFFu) == gen) {
        if (rev_tracked(s->tag)) rev_del_locked(s->ptr, h);
        s->live = 0; s->ptr = NULL; s->owner = 0; s->tag = STAG_NONE;
        s->gen = (s->gen + 1u) & 0x7FFFFFu;
        if (s->gen == 0) s->gen = 1;
    }
    pthread_mutex_unlock(&g_slab_mu);
}

static void slab_remove_by_owner(uint64_t owner) {
    if (!owner) return;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 1; i < SQ_SLAB_CAP; i++) {
        SqSlot *s = &g_slab[i];
        if (s->live && s->owner == owner) {
            uint64_t h = SQ_SLAB_MAGIC | ((uint64_t)(s->gen & 0x7FFFFFu) << 17) | ((uint64_t)i << 3);
            if (rev_tracked(s->tag)) rev_del_locked(s->ptr, h);
            s->live = 0; s->ptr = NULL; s->owner = 0; s->tag = STAG_NONE;
            s->gen = (s->gen + 1u) & 0x7FFFFFu;
            if (s->gen == 0) s->gen = 1;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
}

static int32_t reply_bytes(const void *src, size_t n, uint8_t *ob, uint32_t oc, uint64_t *rep) {
    rep[4] = (uint64_t)n;
    if (n == 0) return ASPF_SQ_OK;
    if (n <= oc && ob) { memcpy(ob, src, n); return ASPF_SQ_OK; }
    uint8_t *copy = (uint8_t *)malloc(n);
    if (!copy) return ASPF_SQ_UNAVAILABLE;
    memcpy(copy, src, n);
    free(g_spill_buf); g_spill_buf = copy; g_spill_len = (uint32_t)n;
    g_spill_seq++; if (g_spill_seq == 0) g_spill_seq = 1;
    rep[3] = g_spill_seq;
    return ASPF_SQ_BUFFER_TOO_SMALL;
}

static char *copy_cstr(const uint8_t *p, uint32_t n) {
    char *s = (char *)malloc((size_t)n + 1u);
    if (!s) return NULL;
    if (n) memcpy(s, p, n);
    s[n] = '\0';
    return s;
}

static uint16_t *utf8_to_utf16le(const uint8_t *s, uint32_t n) {
    uint16_t *out = (uint16_t *)calloc((size_t)n + 2u, 2u);
    if (!out) return NULL;
    size_t i = 0, o = 0;
    while (i < n) {
        uint32_t cp = s[i++];
        if (cp >= 0xF0u && i + 2 < n) {
            cp = ((cp & 7u) << 18) | ((uint32_t)(s[i] & 0x3Fu) << 12) | ((uint32_t)(s[i+1] & 0x3Fu) << 6) | (uint32_t)(s[i+2] & 0x3Fu);
            i += 3;
            cp -= 0x10000u;
            out[o++] = (uint16_t)(0xD800u + (cp >> 10));
            out[o++] = (uint16_t)(0xDC00u + (cp & 0x3FFu));
            continue;
        } else if (cp >= 0xE0u && i + 1 < n) {
            cp = ((cp & 0x0Fu) << 12) | ((uint32_t)(s[i] & 0x3Fu) << 6) | (uint32_t)(s[i+1] & 0x3Fu);
            i += 2;
        } else if (cp >= 0xC0u && i < n) {
            cp = ((cp & 0x1Fu) << 6) | (uint32_t)(s[i] & 0x3Fu);
            i += 1;
        }
        out[o++] = (uint16_t)cp;
    }
    out[o] = 0;
    return out;
}

#define ASPF_SQLITE_BRIDGE_INTERNAL
#include "sqlite_bridge_cb.h"

// ---- Guest callback stack push/pop ----

uint64_t aspf_runner_sqlite_push_guest_cb(aspf_sqlite_guest_cb_fn fn, uint64_t ctx_h) {
    if (g_cb_depth >= SQ_CB_STACK_MAX) return 0;
    g_cb_stk[g_cb_depth].fn = fn;
    g_cb_stk[g_cb_depth].ctx_h = ctx_h;
    g_cb_depth++;
    return (uint64_t)g_cb_depth;
}

void aspf_runner_sqlite_pop_guest_cb(uint64_t token) {
    if (token != 0 && g_cb_depth == (uint32_t)token) {
        g_cb_depth--;
        g_cb_stk[g_cb_depth].fn = NULL;
        g_cb_stk[g_cb_depth].ctx_h = 0;
    }
}

// ---- Grouped op dispatchers ----

static int32_t disp_op_ptr_i32(uint32_t op, uint64_t h, uint64_t *rep) {
    static const char *const kSyms[46] = {
        "sqlite3_close", "sqlite3_close_v2", "sqlite3_errcode", "sqlite3_extended_errcode",
        "sqlite3_error_offset", "sqlite3_system_errno", "sqlite3_step", "sqlite3_finalize",
        "sqlite3_reset", "sqlite3_clear_bindings", "sqlite3_bind_parameter_count", "sqlite3_column_count",
        "sqlite3_data_count", "sqlite3_changes", "sqlite3_total_changes", "sqlite3_get_autocommit",
        "sqlite3_is_interrupted", "sqlite3_complete", "sqlite3_complete16", "sqlite3_db_release_memory",
        "sqlite3_db_cacheflush", "sqlite3_stmt_readonly", "sqlite3_stmt_busy", "sqlite3_stmt_isexplain",
        "sqlite3_expired", "sqlite3_compileoption_used", "sqlite3_mutex_try", "sqlite3_backup_finish",
        "sqlite3_backup_remaining", "sqlite3_backup_pagecount", "sqlite3_blob_close", "sqlite3_blob_bytes",
        "sqlite3_str_errcode", "sqlite3_str_length", "sqlite3_aggregate_count", "sqlite3_value_type",
        "sqlite3_value_numeric_type", "sqlite3_value_int", "sqlite3_value_bytes", "sqlite3_value_bytes16",
        "sqlite3_value_frombind", "sqlite3_value_nochange", "sqlite3_value_encoding", "sqlite3_vtab_on_conflict",
        "sqlite3_vtab_nochange", "sqlite3_vtab_distinct"
    };
    if (op >= 46u) return ASPF_SQ_INVALID_ARG;
    void *fn = sq_sym(kSyms[op]);
    if (!fn) return ASPF_SQ_NOT_SUPPORTED;
    void *p = NULL;
    if (op == 17u || op == 18u || op == 25u) {
        p = (void *)(uintptr_t)h;
    } else if (op == 26u) {
        if (!slab_is_mutex(h, &p, NULL) && h != 0) { rep[0] = 21u; return ASPF_SQ_OK; }
    } else if (op >= 35u && op <= 42u) {
        if (!slab_is_val(h, &p)) { rep[0] = (op == 35u || op == 36u) ? 5u : 0u; return ASPF_SQ_OK; }
    } else if (op == 45u) {
        p = (void *)(uintptr_t)h;
    } else if (h != 0) {
        uint8_t tag = (op <= 5u || (op >= 13u && op <= 16u) || op == 19u || op == 20u || op == 43u) ? STAG_DB
            : ((op >= 6u && op <= 12u) || (op >= 21u && op <= 24u)) ? STAG_STMT
            : (op >= 27u && op <= 29u) ? STAG_BACKUP
            : (op == 30u || op == 31u) ? STAG_BLOB
            : (op == 32u || op == 33u) ? STAG_STR
            : STAG_CTX;
        p = slab_get(h, tag, NULL);
        if (!p) { rep[0] = (op == 0u || op == 1u || op == 7u || op == 27u || op == 30u) ? 21u : 0u; return ASPF_SQ_OK; }
    }
    int32_t rc = FN(int32_t(*)(void*), fn)(p);
    if ((op == 0u || op == 1u) && h != 0 && rc == 0) {
        slab_remove_by_owner(h);
        slab_free(h);
    } else if (op == 7u && h != 0) {
        slab_remove_by_owner(h);
        slab_free(h);
    } else if (op == 8u && h != 0) {
        slab_remove_by_owner(h);
    } else if ((op == 27u || op == 30u) && h != 0) {
        slab_free(h);
    }
    rep[0] = (uint32_t)rc;
    return ASPF_SQ_OK;
}

static int32_t disp_op_ptr_ptr(uint32_t op, uint64_t h, uint64_t *rep) {
    static const char *const kSyms[20] = {
        "sqlite3_errmsg", "sqlite3_errmsg16", "sqlite3_db_handle", "sqlite3_db_mutex",
        "sqlite3_sql", "sqlite3_expanded_sql", "sqlite3_filename_database", "sqlite3_filename_journal",
        "sqlite3_filename_wal", "sqlite3_str_new", "sqlite3_str_finish", "sqlite3_str_value",
        "sqlite3_context_db_handle", "sqlite3_value_text", "sqlite3_value_text16", "sqlite3_value_text16le",
        "sqlite3_value_text16be", "sqlite3_value_blob", "sqlite3_value_dup", "sqlite3_user_data"
    };
    if (op >= 20u) return ASPF_SQ_INVALID_ARG;
    void *fn = sq_sym(kSyms[op]);
    if (!fn) return ASPF_SQ_NOT_SUPPORTED;
    void *p = NULL;
    if (op >= 6u && op <= 8u) {
        p = (void *)(uintptr_t)h;
    } else if (op >= 13u && op <= 18u) {
        if (!slab_is_val(h, &p)) { rep[0] = 0; return ASPF_SQ_OK; }
    } else if (h != 0) {
        uint8_t tag = (op == 0u || op == 1u || op == 3u || op == 9u) ? STAG_DB
            : (op == 2u || op == 4u || op == 5u) ? STAG_STMT
            : (op == 10u || op == 11u) ? STAG_STR
            : STAG_CTX;
        p = slab_get(h, tag, NULL);
        if (!p) { rep[0] = 0; return ASPF_SQ_OK; }
    }
    void *r = FN(void*(*)(void*), fn)(p);
    if (op == 2u || op == 12u) rep[0] = slab_find_by_ptr(r);
    else if (op == 3u) rep[0] = slab_intern(r, STAG_MUTEX_BORROWED, h);
    else if (op == 9u) rep[0] = slab_alloc(r, STAG_STR, 0);
    else if (op == 10u) { if (h != 0) slab_free(h); rep[0] = (uint64_t)(uintptr_t)r; }
    else if (op == 18u) rep[0] = slab_alloc(r, STAG_VAL_DUP, 0);
    else rep[0] = (uint64_t)(uintptr_t)r;
    return ASPF_SQ_OK;
}

static int32_t disp_op_ptr_void(uint32_t op, uint64_t h) {
    static const char *const kSyms[11] = {
        "sqlite3_interrupt", "sqlite3_free_table", "sqlite3_free_filename", "sqlite3_mutex_free",
        "sqlite3_mutex_enter", "sqlite3_mutex_leave", "sqlite3_str_reset", "sqlite3_value_free",
        "sqlite3_result_null", "sqlite3_result_error_nomem", "sqlite3_result_error_toobig"
    };
    if (op >= 11u) return ASPF_SQ_INVALID_ARG;
    void *fn = sq_sym(kSyms[op]);
    if (!fn) return ASPF_SQ_NOT_SUPPORTED;
    void *p = NULL;
    bool free_h = false;
    if (op == 1u || op == 2u) {
        p = (void *)(uintptr_t)h;
    } else if (op >= 3u && op <= 5u) {
        bool owned = false;
        if (!slab_is_mutex(h, &p, &owned)) return ASPF_SQ_OK;
        if (op == 3u) { if (!owned) return ASPF_SQ_OK; free_h = true; }
    } else if (op == 7u) {
        p = slab_get(h, STAG_VAL_DUP, NULL);
        if (!p) return ASPF_SQ_OK;
        free_h = true;
    } else if (h != 0) {
        uint8_t tag = (op == 0u) ? STAG_DB : (op == 6u) ? STAG_STR : STAG_CTX;
        p = slab_get(h, tag, NULL);
        if (!p) return ASPF_SQ_OK;
    }
    FN(void(*)(void*), fn)(p);
    if (free_h) slab_free(h);
    return ASPF_SQ_OK;
}

static int32_t disp_str_append_fmt(const uint64_t a[8], const uint8_t *ib, uint32_t il) {
    void *s = slab_get(a[0], STAG_STR, NULL);
    if (!s) return ASPF_SQ_OK;
    void *fn = sq_sym("sqlite3_str_appendf");
    if (!fn) return ASPF_SQ_NOT_SUPPORTED;
    char spec[128];
    if (il == 0 || il >= sizeof(spec)) return ASPF_SQ_INVALID_ARG;
    memcpy(spec, ib, il); spec[il] = '\0';
    uint32_t ns = (uint32_t)a[1];
    int s0 = (int)(int32_t)a[2], s1 = (int)(int32_t)a[3];
    uint32_t ak = (uint32_t)a[4];
    uint64_t ab = a[5];
    if (ak == 6u) {
        double d = bits_f64(ab);
        if (ns == 0u) FN(void(*)(void*,const char*,...), fn)(s, spec, d);
        else if (ns == 1u) FN(void(*)(void*,const char*,...), fn)(s, spec, s0, d);
        else FN(void(*)(void*,const char*,...), fn)(s, spec, s0, s1, d);
    } else if (ak == 0u || ak == 1u || ak == 2u || ak == 3u) {
        int32_t v = (int32_t)ab;
        if (ns == 0u) FN(void(*)(void*,const char*,...), fn)(s, spec, v);
        else if (ns == 1u) FN(void(*)(void*,const char*,...), fn)(s, spec, s0, v);
        else FN(void(*)(void*,const char*,...), fn)(s, spec, s0, s1, v);
    } else {
        if (ns == 0u) FN(void(*)(void*,const char*,...), fn)(s, spec, ab);
        else if (ns == 1u) FN(void(*)(void*,const char*,...), fn)(s, spec, s0, ab);
        else FN(void(*)(void*,const char*,...), fn)(s, spec, s0, s1, ab);
    }
    return ASPF_SQ_OK;
}

static int32_t disp_set_db_hook(const uint64_t a[8], uint64_t *rep) {
    void *db = slab_get(a[0], STAG_DB, NULL);
    if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
    uint32_t kind = (uint32_t)a[1];
    bool en = a[2] != 0;
    uint32_t param = (uint32_t)a[3];
    if (!en) {
        pthread_mutex_lock(&g_slab_mu);
        SqMeta *m = meta_find_locked(SQ_META_HOOK, hook_meta_key(a[0], kind), false);
        if (m) m->live = 0;
        pthread_mutex_unlock(&g_slab_mu);
    }
    SqHookTag *tag = en ? hook_tag_alloc(a[0], kind) : NULL;
    {
        int (*set_cd)(void*,const char*,void*,void(*)(void*)) = FN(int(*)(void*,const char*,void*,void(*)(void*)), sq_sym("sqlite3_set_clientdata"));
        if (set_cd) {
            char kbuf[48];
            memcpy(kbuf, "\x02__aspf_hk_", 11);
            kbuf[11] = (char)('a' + (kind & 15u)); kbuf[12] = '\0';
            (void)set_cd(db, kbuf, tag, tag ? hook_tag_dtor : NULL);
        }
    }
    int32_t rc = 0;
    switch (kind) {
    case 0: { void *f = sq_sym("sqlite3_busy_handler"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,int(*)(void*,int),void*), f)(db, en ? sq_tramp_busy : NULL, tag); break; }
    case 1: { void *f = sq_sym("sqlite3_progress_handler"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,int,int(*)(void*),void*), f)(db, en ? (int)param : 0, en ? sq_tramp_progress : NULL, tag); break; }
    case 2: { void *f = sq_sym("sqlite3_commit_hook"); if (!f) return ASPF_SQ_NOT_SUPPORTED; (void)FN(void*(*)(void*,int(*)(void*),void*), f)(db, en ? sq_tramp_commit : NULL, tag); break; }
    case 3: { void *f = sq_sym("sqlite3_rollback_hook"); if (!f) return ASPF_SQ_NOT_SUPPORTED; (void)FN(void*(*)(void*,void(*)(void*),void*), f)(db, en ? sq_tramp_rollback : NULL, tag); break; }
    case 4: { void *f = sq_sym("sqlite3_update_hook"); if (!f) return ASPF_SQ_NOT_SUPPORTED; (void)FN(void*(*)(void*,void(*)(void*,int,const char*,const char*,int64_t),void*), f)(db, en ? sq_tramp_update : NULL, tag); break; }
    case 5: { void *f = sq_sym("sqlite3_trace"); if (!f) return ASPF_SQ_NOT_SUPPORTED; (void)FN(void*(*)(void*,void(*)(void*,const char*),void*), f)(db, en ? sq_tramp_trace : NULL, tag); break; }
    case 6: { void *f = sq_sym("sqlite3_trace_v2"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,unsigned,int(*)(unsigned,void*,void*,void*),void*), f)(db, en ? param : 0u, en ? sq_tramp_trace_v2 : NULL, tag); break; }
    case 7: { void *f = sq_sym("sqlite3_profile"); if (!f) return ASPF_SQ_NOT_SUPPORTED; (void)FN(void*(*)(void*,void(*)(void*,const char*,uint64_t),void*), f)(db, en ? sq_tramp_profile : NULL, tag); break; }
    case 8: { void *f = sq_sym("sqlite3_set_authorizer"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,int(*)(void*,int,const char*,const char*,const char*,const char*),void*), f)(db, en ? sq_tramp_auth : NULL, tag); break; }
    case 9: { void *f = sq_sym("sqlite3_wal_hook"); if (!f) return ASPF_SQ_NOT_SUPPORTED; (void)FN(void*(*)(void*,int(*)(void*,void*,const char*,int),void*), f)(db, en ? sq_tramp_wal : NULL, tag); break; }
    case 10: { void *f = sq_sym("sqlite3_collation_needed"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,void*,void(*)(void*,void*,int,const void*)), f)(db, tag, en ? sq_tramp_coll_needed : NULL); break; }
    case 11: { void *f = sq_sym("sqlite3_collation_needed16"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,void*,void(*)(void*,void*,int,const void*)), f)(db, tag, en ? sq_tramp_coll_needed : NULL); break; }
    default: return ASPF_SQ_INVALID_ARG;
    }
    rep[0] = (uint32_t)rc;
    return ASPF_SQ_OK;
}

static int32_t disp_ext(uint32_t subop, const uint64_t a[8], const uint8_t *ib, uint32_t il, uint8_t *ob, uint32_t oc, uint64_t *rep) {
    switch (subop) {
    case 74: case 75: {
        bool is_db = a[0] != 0;
        const char *sym = (subop == 74) ? (is_db ? "sqlite3_db_status" : "sqlite3_status")
                                        : (is_db ? "sqlite3_db_status64" : "sqlite3_status64");
        void *f = sq_sym(sym); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *db = is_db ? slab_get(a[1], STAG_DB, NULL) : NULL;
        if (is_db && !db) { rep[0] = 21u; return ASPF_SQ_OK; }
        if (subop == 74) {
            int cur = 0, hi = 0;
            int rc = is_db ? FN(int(*)(void*,int,int*,int*,int), f)(db, (int)a[2], &cur, &hi, (int)a[3])
                           : FN(int(*)(int,int*,int*,int), f)((int)a[2], &cur, &hi, (int)a[3]);
            rep[0] = (uint32_t)rc; rep[1] = (uint32_t)cur; rep[2] = (uint32_t)hi;
        } else {
            int64_t cur = 0, hi = 0;
            int rc = is_db ? FN(int(*)(void*,int,int64_t*,int64_t*,int), f)(db, (int)a[2], &cur, &hi, (int)a[3])
                           : FN(int(*)(int,int64_t*,int64_t*,int), f)((int)a[2], &cur, &hi, (int)a[3]);
            rep[0] = (uint32_t)rc; rep[1] = (uint64_t)cur; rep[2] = (uint64_t)hi;
        }
        return ASPF_SQ_OK;
    }
    case 76: { // config
        void *f = sq_sym("sqlite3_config"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        int op = (int)a[0], rc;
        if (op == 1 || op == 2 || op == 3) rc = FN(int(*)(int,...), f)(op);
        else if (op == 13) rc = FN(int(*)(int,...), f)(op, (int)a[1], (int)a[2]);
        else if (op == 22 || op == 29) rc = FN(int(*)(int,...), f)(op, (int64_t)a[1], (int64_t)a[2]);
        else rc = FN(int(*)(int,...), f)(op, (int)a[1]);
        rep[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 77: { // db_config
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_db_config"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        int op = (int)a[1], outv = 0, rc;
        if (op == 1000) rc = FN(int(*)(void*,int,...), f)(db, op, (const char *)(uintptr_t)a[2]);
        else rc = FN(int(*)(void*,int,...), f)(db, op, (int)a[2], a[3] ? &outv : NULL);
        rep[0] = (uint32_t)rc; rep[1] = (uint32_t)outv; return ASPF_SQ_OK;
    }
    case 78: { // test_control
        void *f = sq_sym("sqlite3_test_control"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        int op = (int)a[0], outv = 0, rc;
        if (op == 22 || op == 23) rc = FN(int(*)(int,...), f)(op);
        else if (op == 12 || op == 13) rc = FN(int(*)(int,...), f)(op, (int)a[1]);
        else if (op == 15 || op == 24) {
            void *db = slab_get(a[1], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
            rc = FN(int(*)(int,...), f)(op, db, (unsigned)a[2]);
        } else if (op == 16) {
            void *db = slab_get(a[1], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
            rc = FN(int(*)(int,...), f)(op, db, &outv);
        } else { rep[0] = 21u; return ASPF_SQ_OK; }
        rep[0] = (uint32_t)rc; rep[1] = (uint32_t)outv; return ASPF_SQ_OK;
    }
    case 79: { // backup_init
        void *dd = slab_get(a[0], STAG_DB, NULL), *sd = slab_get(a[2], STAG_DB, NULL);
        void *f = sq_sym("sqlite3_backup_init"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *b = FN(void*(*)(void*,const char*,void*,const char*), f)(dd, (const char *)(uintptr_t)a[1], sd, (const char *)(uintptr_t)a[3]);
        rep[0] = slab_alloc(b, STAG_BACKUP, 0); return ASPF_SQ_OK;
    }
    case 80: { // blob_open
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_blob_open"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *bl = NULL;
        int rc = FN(int(*)(void*,const char*,const char*,const char*,int64_t,int,void**), f)(
            db, (const char *)(uintptr_t)a[1], (const char *)(uintptr_t)a[2], (const char *)(uintptr_t)a[3], (int64_t)a[4], (int)a[5], &bl);
        rep[0] = (uint32_t)rc; rep[1] = slab_alloc(bl, STAG_BLOB, 0); return ASPF_SQ_OK;
    }
    case 81: {
        void *bl = slab_get(a[0], STAG_BLOB, NULL); if (!bl) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_blob_reopen"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,int64_t), f)(bl, (int64_t)a[1]); return ASPF_SQ_OK;
    }
    case 82: {
        void *bl = slab_get(a[1], STAG_BLOB, NULL); if (!bl) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym(a[0] ? "sqlite3_blob_write" : "sqlite3_blob_read"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,void*,int,int), f)(bl, (void *)(uintptr_t)a[2], (int)a[3], (int)a[4]);
        return ASPF_SQ_OK;
    }
    case 83: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_wal_checkpoint_v2"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        int nlog = 0, nckpt = 0;
        int rc = FN(int(*)(void*,const char*,int,int*,int*), f)(db, (const char *)(uintptr_t)a[1], (int)a[2], &nlog, &nckpt);
        rep[0] = (uint32_t)rc; rep[1] = (uint32_t)nlog; rep[2] = (uint32_t)nckpt; return ASPF_SQ_OK;
    }
    case 84: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 0; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_serialize"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        int64_t sz = 0;
        void *p = FN(void*(*)(void*,const char*,int64_t*,unsigned), f)(db, (const char *)(uintptr_t)a[1], &sz, (unsigned)a[2]);
        rep[0] = (uint64_t)(uintptr_t)p; rep[1] = (uint64_t)sz; return ASPF_SQ_OK;
    }
    case 85: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_deserialize"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,const char*,unsigned char*,int64_t,int64_t,unsigned), f)(
            db, (const char *)(uintptr_t)a[1], (unsigned char *)(uintptr_t)a[2], (int64_t)a[3], (int64_t)a[4], (unsigned)a[5]);
        return ASPF_SQ_OK;
    }
    case 86: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_file_control"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,const char*,int,void*), f)(db, (const char *)(uintptr_t)a[1], (int)a[2], (void *)(uintptr_t)a[3]);
        return ASPF_SQ_OK;
    }
    case 87: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_file_control"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *outp = NULL;
        int op = (int)a[2];
        int rc = FN(int(*)(void*,const char*,int,void*), f)(db, (const char *)(uintptr_t)a[1], op, &outp);
        uint64_t mapped = (uint64_t)(uintptr_t)outp;
        if (rc == 0 && outp != NULL) {
            if (op == 27) {
                uint64_t fh = slab_find_by_ptr(outp);
                mapped = fh ? fh : slab_intern(outp, STAG_VFS_BUILTIN, 0);
            } else {
                (void)sq_file_lookup(outp);
            }
        }
        rep[0] = (uint32_t)rc; rep[1] = mapped; return ASPF_SQ_OK;
    }
    case 88: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_exec"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,const char*,void*,void*,char**), f)(db, "PRAGMA encoding='UTF-16le'", NULL, NULL, NULL);
        return ASPF_SQ_OK;
    }
    case 90: {
        void *st = slab_get(a[0], STAG_STMT, NULL); if (!st) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_bind_pointer"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,int,void*,const char*,void(*)(void*)), f)(st, (int)a[1], (void *)(uintptr_t)a[2], SQ_GUEST_PTR_TYPE, sq_tramp_ptr_dtor);
        return ASPF_SQ_OK;
    }
    case 91: {
        void *c = slab_get(a[0], STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_result_pointer"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        FN(void(*)(void*,void*,const char*,void(*)(void*)), f)(c, (void *)(uintptr_t)a[1], SQ_GUEST_PTR_TYPE, sq_tramp_ptr_dtor);
        return ASPF_SQ_OK;
    }
    case 92: {
        void *v = NULL; if (!slab_is_val(a[0], &v)) { rep[0] = 0; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_value_pointer"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint64_t)(uintptr_t)FN(void*(*)(void*,const char*), f)(v, SQ_GUEST_PTR_TYPE);
        return ASPF_SQ_OK;
    }
    case 93: return disp_set_db_hook(a, rep);
    case 94: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_create_collation_v2"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        char *nm = copy_cstr(ib, il); if (!nm) return ASPF_SQ_UNAVAILABLE;
        bool rm = a[3] != 0;
        int rc = FN(int(*)(void*,const char*,int,void*,int(*)(void*,int,const void*,int,const void*),void(*)(void*)), f)(
            db, nm, (int)a[1], rm ? NULL : (void *)(uintptr_t)a[2], rm ? NULL : sq_tramp_coll_cmp, rm ? NULL : sq_tramp_coll_dtor);
        free(nm); rep[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 95: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        char *nm = copy_cstr(ib, il); if (!nm) return ASPF_SQ_UNAVAILABLE;
        uint32_t mask = (uint32_t)a[4]; bool is_win = a[5] != 0; int rc;
        void *ud = (void *)(uintptr_t)a[3];
        if (is_win) {
            void *f = sq_sym("sqlite3_create_window_function");
            if (!f) { free(nm); return ASPF_SQ_NOT_SUPPORTED; }
            rc = FN(int(*)(void*,const char*,int,int,void*,void(*)(void*,int,void**),void(*)(void*),void(*)(void*),void(*)(void*,int,void**),void(*)(void*)), f)(
                db, nm, (int)a[1], (int)a[2], ud, (mask&2)?sq_tramp_xstep:NULL, (mask&4)?sq_tramp_xfinal:NULL, (mask&8)?sq_tramp_xvalue:NULL, (mask&16)?sq_tramp_xinverse:NULL, sq_tramp_fdestroy);
        } else {
            void *f = sq_sym("sqlite3_create_function_v2");
            if (!f) { free(nm); return ASPF_SQ_NOT_SUPPORTED; }
            rc = FN(int(*)(void*,const char*,int,int,void*,void(*)(void*,int,void**),void(*)(void*,int,void**),void(*)(void*),void(*)(void*)), f)(
                db, nm, (int)a[1], (int)a[2], (mask&7)?ud:NULL, (mask&1)?sq_tramp_xfunc:NULL, (mask&2)?sq_tramp_xstep:NULL, (mask&4)?sq_tramp_xfinal:NULL, (mask&7)?sq_tramp_fdestroy:NULL);
        }
        free(nm); rep[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 96: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_overload_function"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,const char*,int), f)(db, (const char *)(uintptr_t)a[1], (int)a[2]);
        return ASPF_SQ_OK;
    }
    case 97: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_autovacuum_pages"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        bool clr = a[3] != 0;
        rep[0] = (uint32_t)FN(int(*)(void*,unsigned(*)(void*,const char*,unsigned,unsigned,unsigned),void*,void(*)(void*)), f)(
            db, (clr || !a[2]) ? NULL : sq_tramp_av, clr ? NULL : (void *)(uintptr_t)a[1], clr ? NULL : sq_tramp_av_dtor);
        return ASPF_SQ_OK;
    }
    case 98: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_set_clientdata"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        char *k = copy_cstr(ib, il); if (!k) return ASPF_SQ_UNAVAILABLE;
        bool clr = a[2] != 0;
        int rc = FN(int(*)(void*,const char*,void*,void(*)(void*)), f)(db, k, clr ? NULL : (void *)(uintptr_t)a[1], clr ? NULL : sq_tramp_cd_dtor);
        free(k); rep[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 99: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 0; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_get_clientdata"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        char *k = copy_cstr(ib, il); if (!k) return ASPF_SQ_UNAVAILABLE;
        rep[0] = (uint64_t)(uintptr_t)FN(void*(*)(void*,const char*), f)(db, k);
        free(k); return ASPF_SQ_OK;
    }
    case 100: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_rtree_geometry_callback"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,const char*,int(*)(SqRtreeGeom*,int,double*,int*),void*), f)(
            db, (const char *)(uintptr_t)a[1], sq_tramp_rtree_geom, (void *)(uintptr_t)a[2]);
        return ASPF_SQ_OK;
    }
    case 101: { // vtab_register
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_create_module_v2"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        bool rm = ((a[5] >> 16) & 1u) != 0;
        if (rm) {
            rep[0] = (uint32_t)FN(int(*)(void*,const char*,const void*,void*,void(*)(void*)), f)(db, (const char *)(uintptr_t)a[1], NULL, NULL, NULL);
            return ASPF_SQ_OK;
        }
        SqVtabMod *vm = (SqVtabMod *)calloc(1, sizeof(SqVtabMod));
        if (!vm) { rep[0] = 7u; return ASPF_SQ_OK; }
        uint32_t mask = (uint32_t)a[4];
        bool epon = (a[5] & 1u) != 0;
        vm->tok = a[2]; vm->db_h = a[0]; vm->shadow_slot = (int32_t)((a[5] >> 1) & 0x7FFFu) - 1;
        vm->native_mod.iVersion = (int)a[3] > 2 ? 2 : (int)a[3];
        if ((mask & 1u) != 0 && !epon) vm->native_mod.m[0] = (void *)(uintptr_t)sq_vt_create;
        else if ((mask & 1u) != 0) vm->native_mod.m[0] = (void *)(uintptr_t)sq_vt_connect;
        vm->native_mod.m[1] = (void *)(uintptr_t)sq_vt_connect;
        vm->native_mod.m[2] = (void *)(uintptr_t)sq_vt_best_index;
        vm->native_mod.m[3] = (void *)(uintptr_t)sq_vt_disconnect;
        vm->native_mod.m[4] = (mask & (1u << 4)) ? (void *)(uintptr_t)sq_vt_destroy : (void *)(uintptr_t)sq_vt_disconnect;
        vm->native_mod.m[5] = (void *)(uintptr_t)sq_vt_open;
        vm->native_mod.m[6] = (void *)(uintptr_t)sq_vt_close;
        vm->native_mod.m[7] = (void *)(uintptr_t)sq_vt_filter;
        vm->native_mod.m[8] = (void *)(uintptr_t)sq_vt_next;
        vm->native_mod.m[9] = (void *)(uintptr_t)sq_vt_eof;
        vm->native_mod.m[10] = (void *)(uintptr_t)sq_vt_column;
        vm->native_mod.m[11] = (void *)(uintptr_t)sq_vt_rowid;
        if (mask & (1u << 12)) vm->native_mod.m[12] = (void *)(uintptr_t)sq_vt_update;
        int rc = FN(int(*)(void*,const char*,const void*,void*,void(*)(void*)), f)(
            db, (const char *)(uintptr_t)a[1], &vm->native_mod, vm, sq_vt_mod_destroy);
        if (rc != 0 && rc == 21) free(vm);
        rep[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 102: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_drop_modules"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        if (a[1] != 0) { rep[0] = (uint32_t)FN(int(*)(void*,const char**), f)(db, NULL); return ASPF_SQ_OK; }
        uint32_t n = il / 8u;
        const char **arr = (const char **)calloc((size_t)n + 1u, sizeof(char *));
        if (!arr) { rep[0] = 7u; return ASPF_SQ_OK; }
        for (uint32_t i = 0; i < n; i++) arr[i] = (const char *)(uintptr_t)rd_u64_at(ib + (size_t)i * 8u);
        int rc = FN(int(*)(void*,const char**), f)(db, arr);
        free(arr); rep[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 103: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_declare_vtab"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,const char*), f)(db, (const char *)(uintptr_t)a[1]); return ASPF_SQ_OK;
    }
    case 104: {
        void *db = slab_get(a[0], STAG_DB, NULL); if (!db) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_vtab_config"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,int,...), f)(db, (int)a[1], (int)a[2]); return ASPF_SQ_OK;
    }
    case 105: {
        void *f = sq_sym("sqlite3_vtab_in"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int(*)(void*,int,int), f)((void *)(uintptr_t)a[0], (int)a[1], (int)a[2]); return ASPF_SQ_OK;
    }
    case 106: {
        void *v = NULL; if (!slab_is_val(a[1], &v)) { rep[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym(a[0] ? "sqlite3_vtab_in_first" : "sqlite3_vtab_in_next"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *outv = NULL;
        int rc = FN(int(*)(void*,void**), f)(v, &outv);
        rep[0] = (uint32_t)rc; rep[1] = outv ? slab_intern(outv, STAG_VAL_BORROWED, 0) : 0; return ASPF_SQ_OK;
    }
    case 107: {
        void *f = sq_sym("sqlite3_vtab_rhs_value"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *outv = NULL;
        int rc = FN(int(*)(void*,int,void**), f)((void *)(uintptr_t)a[0], (int)a[1], &outv);
        rep[0] = (uint32_t)rc; rep[1] = outv ? slab_intern(outv, STAG_VAL_BORROWED, 0) : 0; return ASPF_SQ_OK;
    }
    case 108: { // vfs_find
        void *f = sq_sym("sqlite3_vfs_find"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        char *nm = a[0] ? copy_cstr(ib, il) : NULL;
        SqNativeVfs *v = FN(SqNativeVfs*(*)(const char*), f)(nm);
        free(nm);
        if (!v || !v->zName) { rep[0] = 0; return ASPF_SQ_OK; }
        rep[0] = 1;
        rep[1] = slab_intern(v, STAG_VFS_BUILTIN, 0);
        rep[2] = (uint64_t)(uint32_t)v->szOsFile | ((uint64_t)(uint32_t)v->mxPathname << 32);
        return reply_bytes(v->zName, strlen(v->zName), ob, oc, rep);
    }
    case 109: { // vfs_register_bridge
        void *f = sq_sym("sqlite3_vfs_register"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        if (il == 0 || il >= 127u) return ASPF_SQ_INVALID_ARG;
        uint64_t entry_id = a[4];
        pthread_mutex_lock(&g_slab_mu);
        SqVfsEnt *ve = vfs_ent_find_locked(entry_id, false);
        SqVfsEnt copy; bool ok = (ve != NULL);
        if (ok) copy = *ve;
        pthread_mutex_unlock(&g_slab_mu);
        if (!ok) { rep[0] = 12u; return ASPF_SQ_OK; }
        SqVfsBridge *vb = (SqVfsBridge *)calloc(1, sizeof(SqVfsBridge));
        if (!vb) { rep[0] = 7u; return ASPF_SQ_OK; }
        vb->bridge_id = a[0]; vb->guest_vfs_va = copy.guest_va;
        vb->guest_file_size = (int32_t)a[1];
        memcpy(vb->methods, copy.methods, sizeof(vb->methods));
        memcpy(vb->priv_name, ib, il); vb->priv_name[il] = '\0';
        vb->native_vfs.iVersion = (a[3] & 2u) ? 2 : 1;
        vb->native_vfs.szOsFile = (int)sizeof(SqFileBridge);
        vb->native_vfs.mxPathname = (int)a[2];
        vb->native_vfs.zName = vb->priv_name;
        vb->native_vfs.m[0] = (void *)(uintptr_t)sq_vfs_open;
        vb->native_vfs.m[1] = (void *)(uintptr_t)sq_vfs_delete;
        vb->native_vfs.m[2] = (void *)(uintptr_t)sq_vfs_access;
        vb->native_vfs.m[3] = (void *)(uintptr_t)sq_vfs_fullpath;
        vb->native_vfs.m[8] = (void *)(uintptr_t)sq_vfs_random;
        vb->native_vfs.m[9] = (void *)(uintptr_t)sq_vfs_sleep;
        vb->native_vfs.m[10] = (void *)(uintptr_t)sq_vfs_time;
        if (a[3] & 1u) vb->native_vfs.m[11] = (void *)(uintptr_t)sq_vfs_lasterr;
        if (a[3] & 2u) vb->native_vfs.m[12] = (void *)(uintptr_t)sq_vfs_time64;
        int rc = FN(int(*)(void*,int), f)(&vb->native_vfs, 0);
        if (rc != 0) { free(vb); rep[0] = (uint32_t)rc; return ASPF_SQ_OK; }
        rep[0] = 0; rep[1] = slab_alloc(vb, STAG_VFS_BRIDGE, 0); return ASPF_SQ_OK;
    }
    case 110: { // vfs_unregister_bridge
        void *vb = slab_get(a[0], STAG_VFS_BRIDGE, NULL);
        if (!vb) { rep[0] = 12u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_vfs_unregister"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        int rc = FN(int(*)(void*), f)(vb);
        rep[0] = (uint32_t)rc;
        return ASPF_SQ_OK;
    }
    case 111: { // set_directory(a0=dir_type: 1=data, 2=temp; a1=has_path: 0/1; in=utf8 host path)
        uint64_t dir_type = a[0];
        bool has_path = (a[1] != 0u);
        if (dir_type != 1u && dir_type != 2u) return ASPF_SQ_INVALID_ARG;
        char *next = NULL;
        uint32_t stored_len = 0u;
        if (has_path) {
            if (il > 65536u || (il > 0u && !ib)) return ASPF_SQ_INVALID_ARG;
            if (il > 0u && memchr(ib, '\0', (size_t)il) != NULL) return ASPF_SQ_INVALID_ARG;
            next = (char *)malloc((size_t)il + 1u);
            if (!next) return ASPF_SQ_UNAVAILABLE;
            if (il > 0u) memcpy(next, ib, (size_t)il);
            next[il] = '\0';
            stored_len = il;
        }
        const char *sym_name = (dir_type == 1u) ? "sqlite3_data_directory" : "sqlite3_temp_directory";
        char **sym_ptr = (char **)sq_sym(sym_name);
        pthread_mutex_lock(&g_dir_mu);
        char **slot = (dir_type == 1u) ? &g_data_dir : &g_temp_dir;
        char *prev = *slot;
        *slot = next;
        if (sym_ptr != NULL) *sym_ptr = next;
        pthread_mutex_unlock(&g_dir_mu);
        free(prev);
        rep[0] = (sym_ptr != NULL) ? 1u : 0u;
        rep[1] = (uint64_t)stored_len;
        return ASPF_SQ_OK;
    }
    default: return ASPF_SQ_NOT_SUPPORTED;
    }
}

// ---- Main entry point ----

int32_t aspf_runner_sqlite_dispatch(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (!rep_u64) return ASPF_SQ_INVALID_ARG;
    for (int i = 0; i < 6; i++) rep_u64[i] = 0;
    const uint64_t a[8] = { a0, a1, a2, a3, a4, a5, a6, a7 };
    if (subop >= 74u) return disp_ext(subop, a, in_buf, in_len, out_buf, out_cap, rep_u64);

    switch (subop) {
    case 0: { // HAS_SYM
        char *nm = copy_cstr(in_buf, in_len); if (!nm) return ASPF_SQ_UNAVAILABLE;
        rep_u64[0] = sq_sym(nm) ? 1u : 0u; free(nm); return ASPF_SQ_OK;
    }
    case 1: { // PROBE_HANDLE
        uint32_t idx, gen;
        if (!slab_decode(a0, &idx, &gen)) return ASPF_SQ_OK;
        pthread_mutex_lock(&g_slab_mu);
        SqSlot *s = &g_slab[idx];
        if (s->live && (s->gen & 0x7FFFFFu) == gen) { rep_u64[0] = 1; rep_u64[1] = s->tag; rep_u64[2] = gen; }
        pthread_mutex_unlock(&g_slab_mu);
        return ASPF_SQ_OK;
    }
    case 2: { // TAKE_SPILL
        if (!g_spill_buf || a0 != g_spill_seq || g_spill_len > out_cap || !out_buf) return ASPF_SQ_INVALID_ARG;
        memcpy(out_buf, g_spill_buf, g_spill_len); rep_u64[4] = g_spill_len;
        free(g_spill_buf); g_spill_buf = NULL; g_spill_len = 0; g_spill_seq = 0;
        return ASPF_SQ_OK;
    }
    case 3: return handle_sync_meta(a, in_buf, in_len);
    case 4: return handle_poll_events(out_buf, out_cap, rep_u64);
    case 5: return handle_get_vtab_scope(out_buf, out_cap, rep_u64);
    case 10: { // OP0_I32
        static const char *const k[7] = { "sqlite3_libversion_number","sqlite3_threadsafe","sqlite3_initialize","sqlite3_shutdown","sqlite3_os_init","sqlite3_os_end","sqlite3_keyword_count" };
        if (a0 >= 7u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint32_t)FN(int32_t(*)(void), f)(); return ASPF_SQ_OK;
    }
    case 11: {
        void *f = sq_sym(a0 == 0 ? "sqlite3_libversion" : "sqlite3_sourceid"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint64_t)(uintptr_t)FN(const char*(*)(void), f)(); return ASPF_SQ_OK;
    }
    case 12: {
        void *f = sq_sym("sqlite3_memory_used"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint64_t)FN(int64_t(*)(void), f)(); return ASPF_SQ_OK;
    }
    case 13: { void *f = sq_sym("sqlite3_thread_cleanup"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void), f)(); return ASPF_SQ_OK; }
    case 14: { void *f = sq_sym("sqlite3_enable_shared_cache"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(int), f)((int)a0); return ASPF_SQ_OK; }
    case 15: { void *f = sq_sym("sqlite3_errstr"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint64_t)(uintptr_t)FN(const char*(*)(int), f)((int)a0); return ASPF_SQ_OK; }
    case 16: { void *f = sq_sym("sqlite3_compileoption_get"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint64_t)(uintptr_t)FN(const char*(*)(int), f)((int)a0); return ASPF_SQ_OK; }
    case 17: {
        void *f = sq_sym("sqlite3_mutex_alloc"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *m = FN(void*(*)(int), f)((int)a0);
        uint8_t tag = ((int)a0 <= 1) ? STAG_MUTEX_OWNED : STAG_MUTEX_BORROWED;
        rep_u64[0] = (tag == STAG_MUTEX_OWNED) ? slab_alloc(m, tag, 0) : slab_intern(m, tag, 0);
        return ASPF_SQ_OK;
    }
    case 18: { void *f = sq_sym("sqlite3_release_memory"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(int), f)((int)a0); return ASPF_SQ_OK; }
    case 19: { void *f = sq_sym("sqlite3_memory_highwater"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint64_t)FN(int64_t(*)(int), f)((int)a0); return ASPF_SQ_OK; }
    case 20: { void *f = sq_sym("sqlite3_soft_heap_limit"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(int), f)((int)a0); return ASPF_SQ_OK; }
    case 21: { void *f = sq_sym("sqlite3_soft_heap_limit64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint64_t)FN(int64_t(*)(int64_t), f)((int64_t)a0); return ASPF_SQ_OK; }
    case 22: { void *f = sq_sym("sqlite3_hard_heap_limit64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint64_t)FN(int64_t(*)(int64_t), f)((int64_t)a0); return ASPF_SQ_OK; }
    case 23: return disp_op_ptr_i32((uint32_t)a0, a1, rep_u64);
    case 24: {
        static const char *const k[4] = { "sqlite3_changes64","sqlite3_total_changes64","sqlite3_last_insert_rowid","sqlite3_value_int64" };
        if (a0 >= 4u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = NULL;
        if (a0 == 3u) { if (!slab_is_val(a1, &p)) return ASPF_SQ_OK; }
        else { p = slab_get(a1, STAG_DB, NULL); if (!p) return ASPF_SQ_OK; }
        rep_u64[0] = (uint64_t)FN(int64_t(*)(void*), f)(p); return ASPF_SQ_OK;
    }
    case 25: {
        void *v = NULL; if (!slab_is_val(a0, &v)) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_value_subtype"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = FN(unsigned(*)(void*), f)(v); return ASPF_SQ_OK;
    }
    case 26: return disp_op_ptr_ptr((uint32_t)a0, a1, rep_u64);
    case 27: return disp_op_ptr_void((uint32_t)a0, a1);
    case 28: {
        static const char *const k[11] = { "sqlite3_extended_result_codes","sqlite3_bind_null","sqlite3_column_type","sqlite3_column_int","sqlite3_column_bytes","sqlite3_column_bytes16","sqlite3_busy_timeout","sqlite3_stmt_explain","sqlite3_backup_step","sqlite3_wal_autocheckpoint","sqlite3_keyword_check" };
        if (a0 >= 11u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = (a0 == 10u) ? (void *)(uintptr_t)a1 : slab_get(a1, (a0==0||a0==6||a0==9)?STAG_DB:(a0==8?STAG_BACKUP:STAG_STMT), NULL);
        if (!p && a0 != 10u) { rep_u64[0] = (a0 == 2u) ? 5u : 21u; return ASPF_SQ_OK; }
        rep_u64[0] = (uint32_t)FN(int(*)(void*,int), f)(p, (int)a2); return ASPF_SQ_OK;
    }
    case 29: {
        void *st = slab_get(a0, STAG_STMT, NULL); if (!st) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_column_int64"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint64_t)FN(int64_t(*)(void*,int), f)(st, (int)a1); return ASPF_SQ_OK;
    }
    case 30: {
        static const char *const k[19] = {
            "sqlite3_bind_parameter_name","sqlite3_column_name","sqlite3_column_name16","sqlite3_column_decltype","sqlite3_column_decltype16",
            "sqlite3_column_database_name","sqlite3_column_database_name16","sqlite3_column_table_name","sqlite3_column_table_name16",
            "sqlite3_column_origin_name","sqlite3_column_origin_name16","sqlite3_column_text","sqlite3_column_text16",
            "sqlite3_column_blob","sqlite3_column_value","sqlite3_db_name","sqlite3_uri_key","sqlite3_get_auxdata","sqlite3_vtab_collation"
        };
        if (a0 >= 19u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = (a0 == 16u || a0 == 18u) ? (void *)(uintptr_t)a1 : slab_get(a1, (a0==15u)?STAG_DB:(a0==17u?STAG_CTX:STAG_STMT), NULL);
        if (!p && a0 != 16u && a0 != 18u) return ASPF_SQ_OK;
        void *r = FN(void*(*)(void*,int), f)(p, (int)a2);
        rep_u64[0] = (a0 == 14u) ? slab_intern(r, STAG_VAL_BORROWED, a1) : (uint64_t)(uintptr_t)r;
        return ASPF_SQ_OK;
    }
    case 31: {
        static const char *const k[4] = { "sqlite3_result_int","sqlite3_result_zeroblob","sqlite3_result_error_code","sqlite3_result_subtype" };
        if (a0 >= 4u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *c = slab_get(a1, STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        FN(void(*)(void*,int), f)(c, (int)a2); return ASPF_SQ_OK;
    }
    case 32: {
        void *f = sq_sym(a0 ? "sqlite3_set_last_insert_rowid" : "sqlite3_result_int64"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = slab_get(a1, a0 ? STAG_DB : STAG_CTX, NULL); if (!p) return ASPF_SQ_OK;
        FN(void(*)(void*,int64_t), f)(p, (int64_t)a2); return ASPF_SQ_OK;
    }
    case 33: {
        static const char *const k[7] = { "sqlite3_bind_parameter_index","sqlite3_transfer_bindings","sqlite3_txn_state","sqlite3_db_readonly","sqlite3_wal_checkpoint","sqlite3_stricmp","sqlite3_strglob" };
        if (a0 >= 7u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p1 = (a0 >= 5u) ? (void *)(uintptr_t)a1 : slab_get(a1, (a0 <= 1u) ? STAG_STMT : STAG_DB, NULL);
        void *p2 = (a0 == 1u) ? slab_get(a2, STAG_STMT, NULL) : (void *)(uintptr_t)a2;
        if ((!p1 && a0 < 5u) || (!p2 && a0 == 1u)) { rep_u64[0] = (a0 == 0 || a0 == 2) ? 0u : 21u; return ASPF_SQ_OK; }
        rep_u64[0] = (uint32_t)FN(int(*)(void*,void*), f)(p1, p2); return ASPF_SQ_OK;
    }
    case 34: {
        static const char *const k[3] = { "sqlite3_db_filename","sqlite3_next_stmt","sqlite3_uri_parameter" };
        if (a0 >= 3u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p1 = (a0 == 2u) ? (void *)(uintptr_t)a1 : slab_get(a1, STAG_DB, NULL);
        void *p2 = (a0 == 1u) ? (a2 ? slab_get(a2, STAG_STMT, NULL) : NULL) : (void *)(uintptr_t)a2;
        if (!p1 && a0 != 2u) return ASPF_SQ_OK;
        void *r = FN(void*(*)(void*,void*), f)(p1, p2);
        rep_u64[0] = (a0 == 1u) ? slab_find_by_ptr(r) : (uint64_t)(uintptr_t)r;
        return ASPF_SQ_OK;
    }
    case 35: {
        static const char *const k[5] = { "sqlite3_bind_int","sqlite3_bind_zeroblob","sqlite3_limit","sqlite3_stmt_status","sqlite3_setlk_timeout" };
        if (a0 >= 5u) return ASPF_SQ_INVALID_ARG;
        void *f = sq_sym(k[a0]); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = slab_get(a1, (a0 == 2u || a0 == 4u) ? STAG_DB : STAG_STMT, NULL);
        if (!p) { rep_u64[0] = (a0 == 2u) ? (uint32_t)-1 : 21u; return ASPF_SQ_OK; }
        rep_u64[0] = (uint32_t)FN(int(*)(void*,int,int), f)(p, (int)a2, (int)a3); return ASPF_SQ_OK;
    }
    case 36: {
        void *st = slab_get(a1, STAG_STMT, NULL); if (!st) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        if (a0 == 0u) { void *f = sq_sym("sqlite3_bind_int64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(void*,int,int64_t), f)(st, (int)a2, (int64_t)a3); }
        else if (a0 == 1u) { void *f = sq_sym("sqlite3_bind_zeroblob64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(void*,int,uint64_t), f)(st, (int)a2, a3); }
        else if (a0 == 2u) { void *v = NULL; if (!slab_is_val(a3, &v)) { rep_u64[0] = 21u; return ASPF_SQ_OK; } void *f = sq_sym("sqlite3_bind_value"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(void*,int,const void*), f)(st, (int)a2, v); }
        else return ASPF_SQ_INVALID_ARG;
        return ASPF_SQ_OK;
    }
    case 40: {
        void *f = sq_sym(a1 ? "sqlite3_malloc64" : "sqlite3_malloc"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = a1 ? FN(void*(*)(uint64_t), f)(a0) : FN(void*(*)(int), f)((int)a0);
        rep_u64[0] = (uint64_t)(uintptr_t)p; return ASPF_SQ_OK;
    }
    case 41: {
        void *f = sq_sym(a2 ? "sqlite3_realloc64" : "sqlite3_realloc"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *p = a2 ? FN(void*(*)(void*,uint64_t), f)((void *)(uintptr_t)a0, a1) : FN(void*(*)(void*,int), f)((void *)(uintptr_t)a0, (int)a1);
        rep_u64[0] = (uint64_t)(uintptr_t)p; return ASPF_SQ_OK;
    }
    case 42: { void *f = sq_sym("sqlite3_free"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*), f)((void *)(uintptr_t)a0); return ASPF_SQ_OK; }
    case 43: { void *f = sq_sym("sqlite3_msize"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = FN(uint64_t(*)(void*), f)((void *)(uintptr_t)a0); return ASPF_SQ_OK; }
    case 44: {
        void *st = slab_get(a0, STAG_STMT, NULL); if (!st) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_bind_double"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint32_t)FN(int(*)(void*,int,double), f)(st, (int)a1, bits_f64(a2)); return ASPF_SQ_OK;
    }
    case 45: {
        void *st = slab_get(a0, STAG_STMT, NULL); if (!st) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_column_double"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = f64_bits(FN(double(*)(void*,int), f)(st, (int)a1)); return ASPF_SQ_OK;
    }
    case 46: {
        void *c = slab_get(a0, STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_result_double"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        FN(void(*)(void*,double), f)(c, bits_f64(a1)); return ASPF_SQ_OK;
    }
    case 47: {
        void *v = NULL; if (!slab_is_val(a0, &v)) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_value_double"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = f64_bits(FN(double(*)(void*), f)(v)); return ASPF_SQ_OK;
    }
    case 50: { // OPEN: in_buf = u32 plen + path [+ u32 vlen + vfs]
        if (in_len < 4u) return ASPF_SQ_INVALID_ARG;
        uint32_t plen = rd_u32_at(in_buf);
        if (4u + plen > in_len) return ASPF_SQ_INVALID_ARG;
        char *path = copy_cstr(in_buf + 4u, plen);
        if (!path) return ASPF_SQ_UNAVAILABLE;
        char *vfs = NULL;
        if (a2 != 0) {
            if (4u + plen + 4u > in_len) { free(path); return ASPF_SQ_INVALID_ARG; }
            uint32_t vlen = rd_u32_at(in_buf + 4u + plen);
            if (8u + plen + vlen > in_len) { free(path); return ASPF_SQ_INVALID_ARG; }
            vfs = copy_cstr(in_buf + 8u + plen, vlen);
            if (!vfs) { free(path); return ASPF_SQ_UNAVAILABLE; }
        }
        void *db = NULL; int rc = 1;
        if (a0 == 0u) {
            void *f = sq_sym("sqlite3_open");
            if (!f) { free(path); free(vfs); return ASPF_SQ_NOT_SUPPORTED; }
            rc = FN(int(*)(const char*,void**), f)(path, &db);
        } else if (a0 == 1u) {
            void *f = sq_sym("sqlite3_open_v2");
            if (!f) { free(path); free(vfs); return ASPF_SQ_NOT_SUPPORTED; }
            rc = FN(int(*)(const char*,void**,int,const char*), f)(path, &db, (int)a1, vfs);
        } else {
            void *f = sq_sym("sqlite3_open16");
            if (!f) { free(path); free(vfs); return ASPF_SQ_NOT_SUPPORTED; }
            uint16_t *w = utf8_to_utf16le(in_buf + 4u, plen);
            if (!w) { free(path); free(vfs); return ASPF_SQ_UNAVAILABLE; }
            rc = FN(int(*)(const void*,void**), f)(w, &db);
            free(w);
        }
        free(path); free(vfs);
        rep_u64[0] = (uint32_t)rc;
        rep_u64[1] = db ? slab_alloc(db, STAG_DB, 0) : 0;
        return ASPF_SQ_OK;
    }
    case 51: { // PREPARE
        void *db = slab_get(a0, STAG_DB, NULL); if (!db) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        uint32_t ver = (uint32_t)a1; bool u16 = a2 != 0;
        const char *sym = u16 ? (ver == 1 ? "sqlite3_prepare16" : ver == 2 ? "sqlite3_prepare16_v2" : "sqlite3_prepare16_v3")
                              : (ver == 1 ? "sqlite3_prepare" : ver == 2 ? "sqlite3_prepare_v2" : "sqlite3_prepare_v3");
        void *f = sq_sym(sym); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        void *stmt = NULL; const void *tail = NULL; int rc;
        if (ver == 3u) rc = FN(int(*)(void*,const void*,int,unsigned,void**,const void**), f)(db, (const void *)(uintptr_t)a3, (int)a4, (unsigned)a5, &stmt, &tail);
        else rc = FN(int(*)(void*,const void*,int,void**,const void**), f)(db, (const void *)(uintptr_t)a3, (int)a4, &stmt, &tail);
        rep_u64[0] = (uint32_t)rc;
        rep_u64[1] = stmt ? slab_alloc(stmt, STAG_STMT, 0) : 0;
        rep_u64[2] = (uint64_t)(uintptr_t)tail;
        return ASPF_SQ_OK;
    }
    case 52: { // BIND_BYTES
        void *st = slab_get(a0, STAG_STMT, NULL); if (!st) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        int enc = (int)(int32_t)a4; void (*dt)(void*) = a5 ? NULL : SQ_TRANSIENT; int rc;
        if (enc == -1) { void *f = sq_sym("sqlite3_bind_blob"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,int,const void*,int,void(*)(void*)), f)(st, (int)a1, (const void *)(uintptr_t)a2, (int)a3, dt); }
        else if (enc == 4) { void *f = sq_sym("sqlite3_bind_text16"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,int,const void*,int,void(*)(void*)), f)(st, (int)a1, (const void *)(uintptr_t)a2, (int)a3, dt); }
        else if (enc == 2 || enc == 3) { void *f = sq_sym("sqlite3_bind_text64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,int,const char*,uint64_t,void(*)(void*),unsigned char), f)(st, (int)a1, (const char *)(uintptr_t)a2, (uint64_t)(uint32_t)a3, dt, (unsigned char)enc); }
        else { void *f = sq_sym("sqlite3_bind_text"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rc = FN(int(*)(void*,int,const char*,int,void(*)(void*)), f)(st, (int)a1, (const char *)(uintptr_t)a2, (int)a3, dt); }
        rep_u64[0] = (uint32_t)rc; return ASPF_SQ_OK;
    }
    case 53: { // RESULT_BYTES
        void *c = slab_get(a0, STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        int enc = (int)(int32_t)a3; void (*dt)(void*) = a4 ? NULL : SQ_TRANSIENT;
        if (enc == -1) { void *f = sq_sym("sqlite3_result_blob"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,const void*,int,void(*)(void*)), f)(c, (const void *)(uintptr_t)a1, (int)a2, dt); }
        else if (enc == 4) { void *f = sq_sym("sqlite3_result_text16"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,const void*,int,void(*)(void*)), f)(c, (const void *)(uintptr_t)a1, (int)a2, dt); }
        else if (enc == 2 || enc == 3) { void *f = sq_sym("sqlite3_result_text64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,const char*,uint64_t,void(*)(void*),unsigned char), f)(c, (const char *)(uintptr_t)a1, (uint64_t)(uint32_t)a2, dt, (unsigned char)enc); }
        else { void *f = sq_sym("sqlite3_result_text"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,const char*,int,void(*)(void*)), f)(c, (const char *)(uintptr_t)a1, (int)a2, dt); }
        return ASPF_SQ_OK;
    }
    case 54: {
        void *c = slab_get(a0, STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        void *f = sq_sym(a3 ? "sqlite3_result_error16" : "sqlite3_result_error"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        FN(void(*)(void*,const void*,int), f)(c, (const void *)(uintptr_t)a1, (int)a2); return ASPF_SQ_OK;
    }
    case 55: {
        void *c = slab_get(a0, STAG_CTX, NULL), *v = NULL; if (!c || !slab_is_val(a1, &v)) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_result_value"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        FN(void(*)(void*,const void*), f)(c, v); return ASPF_SQ_OK;
    }
    case 56: {
        void *c = slab_get(a0, STAG_CTX, NULL); if (!c) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_result_zeroblob64"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint32_t)FN(int(*)(void*,uint64_t), f)(c, a1); return ASPF_SQ_OK;
    }
    case 57: {
        void *c = slab_get(a0, STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_aggregate_context"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint64_t)(uintptr_t)FN(void*(*)(void*,int), f)(c, (int)a1); return ASPF_SQ_OK;
    }
    case 58: {
        void *c = slab_get(a0, STAG_CTX, NULL); if (!c) return ASPF_SQ_OK;
        void *f = sq_sym("sqlite3_set_auxdata"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        FN(void(*)(void*,int,void*,void(*)(void*)), f)(c, (int)a1, (void *)(uintptr_t)a2, NULL); return ASPF_SQ_OK;
    }
    case 59: {
        void *db = slab_get(a0, STAG_DB, NULL); if (!db) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_set_errmsg"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        rep_u64[0] = (uint32_t)FN(int(*)(void*,int,const char*), f)(db, (int)a1, (const char *)(uintptr_t)a2); return ASPF_SQ_OK;
    }
    case 60: {
        void *db = slab_get(a0, STAG_DB, NULL); if (!db) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_get_table"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        char **res = NULL; char *err = NULL; int nr = 0, nc = 0;
        int rc = FN(int(*)(void*,const char*,char***,int*,int*,char**), f)(db, (const char *)(uintptr_t)a1, &res, &nr, &nc, a2 ? &err : NULL);
        rep_u64[0] = (uint32_t)rc; rep_u64[1] = (uint64_t)(uintptr_t)res;
        rep_u64[2] = (uint64_t)(uint32_t)nr | ((uint64_t)(uint32_t)nc << 32);
        rep_u64[3] = (uint64_t)(uintptr_t)err;
        return ASPF_SQ_OK;
    }
    case 61: {
        void *db = slab_get(a0, STAG_DB, NULL); if (!db) { rep_u64[0] = 21u; return ASPF_SQ_OK; }
        void *f = sq_sym("sqlite3_table_column_metadata"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        const char *dt = NULL, *cs = NULL; int nn = 0, pk = 0, ai = 0;
        int rc = FN(int(*)(void*,const char*,const char*,const char*,const char**,const char**,int*,int*,int*), f)(
            db, (const char *)(uintptr_t)a1, (const char *)(uintptr_t)a2, (const char *)(uintptr_t)a3, &dt, &cs, &nn, &pk, &ai);
        rep_u64[0] = (uint32_t)rc; rep_u64[1] = (uint64_t)(uintptr_t)dt; rep_u64[2] = (uint64_t)(uintptr_t)cs;
        rep_u64[3] = (uint64_t)(uint32_t)(nn & 1) | ((uint64_t)(uint32_t)(pk & 0xFFFF) << 16) | ((uint64_t)(uint32_t)(ai & 1) << 32);
        return ASPF_SQ_OK;
    }
    case 62: {
        void *f = sq_sym("sqlite3_keyword_name"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        const char *nm = NULL; int len = 0;
        int rc = FN(int(*)(int,const char**,int*), f)((int)a0, &nm, &len);
        rep_u64[0] = (uint32_t)rc; rep_u64[1] = (uint64_t)(uintptr_t)nm; rep_u64[2] = (uint32_t)len;
        return ASPF_SQ_OK;
    }
    case 63: { void *f = sq_sym("sqlite3_strnicmp"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(const char*,const char*,int), f)((const char *)(uintptr_t)a0, (const char *)(uintptr_t)a1, (int)a2); return ASPF_SQ_OK; }
    case 64: { void *f = sq_sym("sqlite3_strlike"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(const char*,const char*,unsigned), f)((const char *)(uintptr_t)a0, (const char *)(uintptr_t)a1, (unsigned)a2); return ASPF_SQ_OK; }
    case 65: { void *f = sq_sym("sqlite3_uri_boolean"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint32_t)FN(int(*)(const char*,const char*,int), f)((const char *)(uintptr_t)a0, (const char *)(uintptr_t)a1, (int)a2); return ASPF_SQ_OK; }
    case 66: { void *f = sq_sym("sqlite3_uri_int64"); if (!f) return ASPF_SQ_NOT_SUPPORTED; rep_u64[0] = (uint64_t)FN(int64_t(*)(const char*,const char*,int64_t), f)((const char *)(uintptr_t)a0, (const char *)(uintptr_t)a1, (int64_t)a2); return ASPF_SQ_OK; }
    case 67: {
        void *f = sq_sym("sqlite3_create_filename"); if (!f) return ASPF_SQ_NOT_SUPPORTED;
        uint32_t slots = in_len / 8u;
        const char **arr = slots ? (const char **)calloc(slots, sizeof(char *)) : NULL;
        if (slots && !arr) return ASPF_SQ_UNAVAILABLE;
        for (uint32_t i = 0; i < slots; i++) arr[i] = (const char *)(uintptr_t)rd_u64_at(in_buf + (size_t)i * 8u);
        const char *r = FN(const char*(*)(const char*,const char*,const char*,int,const char**), f)(
            (const char *)(uintptr_t)a0, (const char *)(uintptr_t)a1, (const char *)(uintptr_t)a2, (int)(slots / 2u), arr);
        free(arr); rep_u64[0] = (uint64_t)(uintptr_t)r; return ASPF_SQ_OK;
    }
    case 70: { void *s = slab_get(a0, STAG_STR, NULL); if (!s) return ASPF_SQ_OK; void *f = sq_sym("sqlite3_str_append"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,const char*,int), f)(s, (const char *)(uintptr_t)a1, (int)a2); return ASPF_SQ_OK; }
    case 71: { void *s = slab_get(a0, STAG_STR, NULL); if (!s) return ASPF_SQ_OK; void *f = sq_sym("sqlite3_str_appendall"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,const char*), f)(s, (const char *)(uintptr_t)a1); return ASPF_SQ_OK; }
    case 72: { void *s = slab_get(a0, STAG_STR, NULL); if (!s) return ASPF_SQ_OK; void *f = sq_sym("sqlite3_str_appendchar"); if (!f) return ASPF_SQ_NOT_SUPPORTED; FN(void(*)(void*,int,char), f)(s, (int)a1, (char)a2); return ASPF_SQ_OK; }
    case 73: return disp_str_append_fmt(a, in_buf, in_len);
    default: return ASPF_SQ_NOT_SUPPORTED;
    }
}
#endif
