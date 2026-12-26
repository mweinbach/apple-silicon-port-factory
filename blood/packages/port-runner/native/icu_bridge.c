// SPDX-License-Identifier: MIT OR Apache-2.0
// Native ICU C bridge for `WAVE_OP_ICU_OP` (`0x1801`), backed by Apple's
// built-in `/usr/lib/libicucore.A.dylib` (macOS and iOS).
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "icu_bridge.h"

#if !defined(__APPLE__)
uint64_t aspf_runner_icu_push_guest_cb(aspf_icu_guest_cb_fn fn, uint64_t ctx_h) {
    (void)fn; (void)ctx_h; return 0;
}
void aspf_runner_icu_pop_guest_cb(uint64_t token) { (void)token; }
int32_t aspf_runner_icu_dispatch(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)subop; (void)a0; (void)a1; (void)a2; (void)a3; (void)a4; (void)a5; (void)a6; (void)a7;
    (void)in_buf; (void)in_len; (void)out_buf; (void)out_cap;
    if (rep_u64) { for (int i = 0; i < 6; i++) rep_u64[i] = 0; }
    return ASPF_ICU_NOT_SUPPORTED;
}
#else

#include <dlfcn.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

extern void u_getVersion(uint8_t versionArray[4]);

enum {
    U_ZERO_ERR = 0,
    U_ILLEGAL_ARG_ERR = 1,
    U_MEM_ALLOC_ERR = 7,
    U_INVALID_CHAR_ERR = 10,
    U_BUF_OVERFLOW_ERR = 15,
    U_UNSUP_ERR = 16,
    U_INVALID_STATE_ERR = 27,
    ICU_MAX_CAP = 16 * 1024 * 1024,
    ICU_PARSE_ERR_BYTES = 72,
    ICU_SLAB_CAP = 16384,
    ICU_SYM_CAP = 4096,
    ICU_ALIAS_CAP = 16384,
    ICU_UTEXT_CAP = 4096,
    ICU_CB_STACK_MAX = 32,
    UCNV_COMPOUND_TEXT = 33,
    UCNV_CLOSE_REASON = 4
};

#define SLAB_MASK  UINT64_C(0xFFFFFF0000000000)
#define SLAB_MAGIC UINT64_C(0x00005A0000000000)
#define FN(T, p) ((T)(uintptr_t)(p))

enum {
    TAG_NONE = 0, TAG_ENUM = 1, TAG_CAL = 2, TAG_DATE = 3, TAG_NUM = 4, TAG_COL = 5,
    TAG_CNV = 6, TAG_BRK = 7, TAG_NORM = 8, TAG_IDNA = 9, TAG_LDN = 10, TAG_LOCDATA = 11,
    TAG_RES = 12, TAG_TRIE = 13, TAG_MTRIE = 14, TAG_SET = 15, TAG_COLELEM = 16,
    TAG_SEARCH = 17, TAG_MSG = 18, TAG_DATPG = 19, TAG_FMT = 20, TAG_REGION = 21,
    TAG_GENDER = 22, TAG_CPMAP = 23, TAG_BIDI = 24, TAG_BIDIX = 25, TAG_CASEMAP = 26,
    TAG_CFPOS = 27, TAG_CNVSEL = 28, TAG_CSDET = 29, TAG_DTITV = 30, TAG_DTITVRES = 31,
    TAG_FPOSITER = 32, TAG_LISTFMT = 33, TAG_LISTRES = 34, TAG_NUMF = 35, TAG_NUMFRES = 36,
    TAG_NUMRF = 37, TAG_NUMRFRES = 38, TAG_NUMSYS = 39, TAG_PLRULES = 40, TAG_REGEX = 41,
    TAG_RELDATE = 42, TAG_RELDATERES = 43, TAG_SPOOF = 44, TAG_SPOOFRES = 45,
    TAG_SPREP = 46, TAG_TRANS = 47, TAG_FMTVAL = 48
};

typedef struct { uint32_t refs; uint64_t guest_fn; uint64_t guest_ctx; } IcuCnvCb;
typedef struct { uint64_t owner_id; uint64_t guest_fn; uint64_t guest_ctx; } IcuAuxCb;

typedef struct {
    void *ptr;
    void *aux1;
    void *aux2;
    void *aux_uset;
    void *cb1;
    void *cb2;
    uint32_t gen;
    uint16_t tag;
    uint8_t owned;
    uint8_t live;
} SlabSlot;

typedef struct { char name[96]; void *addr; uint8_t state; } SymSlot; // 0=empty,1=ok,2=miss
typedef struct { uint64_t guest; uint64_t slab; uint8_t state; } AliasSlot; // 0=empty,1=live,2=tomb

static pthread_mutex_t g_sym_mu = PTHREAD_MUTEX_INITIALIZER;
static void *g_icu_dl = NULL;
static int g_icu_inited = 0;
static SymSlot g_syms[ICU_SYM_CAP];

static pthread_mutex_t g_slab_mu = PTHREAD_MUTEX_INITIALIZER;
static SlabSlot g_slab[ICU_SLAB_CAP];
static uint32_t g_slab_next = 1;
static AliasSlot g_alias[ICU_ALIAS_CAP];
static uint32_t g_alias_count = 0;
static uintptr_t g_utext[ICU_UTEXT_CAP];
static uint8_t g_utext_st[ICU_UTEXT_CAP];

typedef struct { aspf_icu_guest_cb_fn fn; uint64_t ctx_h; } CbFrame;
static _Thread_local CbFrame g_cb_stk[ICU_CB_STACK_MAX];
static _Thread_local uint32_t g_cb_depth = 0;
static _Thread_local uint64_t g_active_cnv = 0;
static _Thread_local int32_t g_active_reason = -1;
static _Thread_local uint8_t *g_spill_buf = NULL;
static _Thread_local uint32_t g_spill_len = 0;
static _Thread_local uint64_t g_spill_seq = 0;
static _Thread_local uint64_t g_spill_rep[4];

// ---- Symbol lookup (retained LC_LOAD_DYLIB via direct u_getVersion call) ----

static void icu_ensure_init(void) {
    if (__builtin_expect(g_icu_inited, 1)) return;
    pthread_mutex_lock(&g_sym_mu);
    if (!g_icu_inited) {
        uint8_t ver[4] = {0, 0, 0, 0};
        u_getVersion(ver);
        g_icu_dl = dlopen("/usr/lib/libicucore.A.dylib", RTLD_LAZY | RTLD_LOCAL);
        if (!g_icu_dl) g_icu_dl = RTLD_DEFAULT;
        g_icu_inited = 1;
    }
    pthread_mutex_unlock(&g_sym_mu);
}

static uint32_t hash_cstr(const char *s) {
    uint32_t h = 2166136261u;
    while (*s) { h ^= (uint8_t)*s++; h *= 16777619u; }
    return h;
}

static void *icu_sym(const char *name) {
    if (!name || !name[0]) return NULL;
    size_t n = strlen(name);
    if (n >= sizeof(g_syms[0].name)) return NULL;
    icu_ensure_init();
    uint32_t mask = ICU_SYM_CAP - 1u;
    uint32_t idx = hash_cstr(name) & mask;
    pthread_mutex_lock(&g_sym_mu);
    for (uint32_t i = 0; i < ICU_SYM_CAP; i++) {
        SymSlot *sl = &g_syms[(idx + i) & mask];
        if (sl->state == 0) {
            void *p = dlsym(g_icu_dl, name);
            if (!p && g_icu_dl != RTLD_DEFAULT) p = dlsym(RTLD_DEFAULT, name);
            memcpy(sl->name, name, n + 1);
            sl->addr = p;
            sl->state = p ? 1 : 2;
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
    return dlsym(g_icu_dl, name);
}

// ---- Wire reader/writer & per-thread spill buffer ----

typedef struct { const uint8_t *p; size_t len; size_t off; } Rd;
typedef struct { uint8_t *p; size_t len; size_t cap; int oom; } Wr;

static uint32_t rd_u32_at(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t rd_u64_at(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static double bits_f64(uint64_t b) { double d; memcpy(&d, &b, 8); return d; }
static uint64_t f64_bits(double d) { uint64_t b; memcpy(&b, &d, 8); return b; }

static bool rd_u8(Rd *r, uint8_t *v) { if (r->off + 1 > r->len) return false; *v = r->p[r->off++]; return true; }
static bool rd_u32(Rd *r, uint32_t *v) { if (r->len - r->off < 4) return false; *v = rd_u32_at(r->p + r->off); r->off += 4; return true; }
static bool rd_u64(Rd *r, uint64_t *v) { if (r->len - r->off < 8) return false; *v = rd_u64_at(r->p + r->off); r->off += 8; return true; }
static bool rd_bytes(Rd *r, const uint8_t **out, uint32_t *n) {
    if (!rd_u32(r, n)) return false;
    if (*n > r->len - r->off) return false;
    *out = r->p + r->off; r->off += *n; return true;
}
static bool rd_cstr_buf(Rd *r, char *buf, size_t cap) {
    const uint8_t *p; uint32_t n;
    if (!rd_bytes(r, &p, &n) || n >= cap) return false;
    if (n) memcpy(buf, p, n);
    buf[n] = '\0'; return true;
}
static bool rd_cstr_alloc(Rd *r, char **out, uint32_t *n_out, bool opt, bool *has_out) {
    *out = NULL; if (n_out) *n_out = 0; if (has_out) *has_out = true;
    if (opt) { uint8_t h; if (!rd_u8(r, &h)) return false; if (!h) { if (has_out) *has_out = false; return true; } }
    const uint8_t *p; uint32_t n;
    if (!rd_bytes(r, &p, &n)) return false;
    char *s = (char*)malloc((size_t)n + 1);
    if (!s) return false;
    if (n) memcpy(s, p, n);
    s[n] = '\0'; *out = s; if (n_out) *n_out = n; return true;
}
static bool rd_u16_alloc(Rd *r, uint16_t **out, uint32_t *n_out, bool opt, bool *has_out, bool nul_term) {
    *out = NULL; *n_out = 0; if (has_out) *has_out = true;
    if (opt) { uint8_t h; if (!rd_u8(r, &h)) return false; if (!h) { if (has_out) *has_out = false; return true; } }
    uint32_t n; if (!rd_u32(r, &n)) return false;
    if ((size_t)n > (r->len - r->off) / 2) return false;
    size_t extra = nul_term ? 1 : 0;
    if (n == 0 && !nul_term) return true;
    uint16_t *u = (uint16_t*)malloc(((size_t)n + extra) * 2);
    if (!u) return false;
    if (n) { memcpy(u, r->p + r->off, (size_t)n * 2); r->off += (size_t)n * 2; }
    if (nul_term) u[n] = 0;
    *out = u; *n_out = n; return true;
}
static bool rd_i32_alloc(Rd *r, int32_t **out, uint32_t *n_out) {
    *out = NULL; *n_out = 0;
    uint32_t n; if (!rd_u32(r, &n)) return false;
    if ((size_t)n > (r->len - r->off) / 4) return false;
    if (n == 0) return true;
    int32_t *v = (int32_t*)malloc((size_t)n * 4);
    if (!v) return false;
    memcpy(v, r->p + r->off, (size_t)n * 4); r->off += (size_t)n * 4;
    *out = v; *n_out = n; return true;
}

static void wr_grow(Wr *w, size_t add) {
    if (w->oom || add <= w->cap - w->len) return;
    size_t nc = w->cap ? w->cap * 2 : 256;
    while (nc < w->len + add) { if (nc > (size_t)ICU_MAX_CAP * 4) { w->oom = 1; return; } nc *= 2; }
    uint8_t *np = (uint8_t*)realloc(w->p, nc);
    if (!np) { w->oom = 1; return; }
    w->p = np; w->cap = nc;
}
static void wr_raw(Wr *w, const void *src, size_t n) {
    if (!n || w->oom) return;
    wr_grow(w, n); if (w->oom) return;
    memcpy(w->p + w->len, src, n); w->len += n;
}
static void wr_u32(Wr *w, uint32_t v) { wr_raw(w, &v, 4); }
static void wr_lp8(Wr *w, const void *src, uint32_t n) { wr_u32(w, n); wr_raw(w, src, n); }
static void wr_lp16(Wr *w, const uint16_t *src, uint32_t n) { wr_u32(w, n); wr_raw(w, src, (size_t)n * 2); }

static int32_t reply_bytes(
    const void *data, size_t len, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep
) {
    if (len > UINT32_MAX) return ASPF_ICU_INVALID_ARG;
    rep[4] = (uint64_t)len;
    if (len == 0) return ASPF_ICU_OK;
    if (out_buf && out_cap >= len) { memcpy(out_buf, data, len); return ASPF_ICU_OK; }
    uint8_t *cp = (uint8_t*)malloc(len);
    if (!cp) return ASPF_ICU_UNAVAILABLE;
    memcpy(cp, data, len);
    free(g_spill_buf);
    g_spill_buf = cp; g_spill_len = (uint32_t)len; g_spill_seq++;
    if (g_spill_seq == 0) g_spill_seq = 1;
    g_spill_rep[0] = rep[0]; g_spill_rep[1] = rep[1]; g_spill_rep[2] = rep[2]; g_spill_rep[3] = rep[5];
    rep[3] = g_spill_seq;
    return ASPF_ICU_BUFFER_TOO_SMALL;
}

static int32_t reply_wr(Wr *w, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    int32_t rc = w->oom ? ASPF_ICU_UNAVAILABLE : reply_bytes(w->p, w->len, out_buf, out_cap, rep);
    free(w->p); return rc;
}

static uint32_t clamp_cap(int32_t cap) {
    if (cap <= 0) return 0;
    return (uint32_t)cap > (uint32_t)ICU_MAX_CAP ? (uint32_t)ICU_MAX_CAP : (uint32_t)cap;
}

static uint16_t *alloc_init_u16(int32_t cap, const uint16_t *init, uint32_t init_n, uint32_t *out_cap) {
    uint32_t c = clamp_cap(cap);
    *out_cap = c;
    if (c == 0) return NULL;
    uint16_t *b = (uint16_t*)calloc(c, 2);
    if (!b) return NULL;
    uint32_t cp = init_n < c ? init_n : c;
    if (cp && init) memcpy(b, init, (size_t)cp * 2);
    return b;
}

static size_t u16_ret_units(uint32_t cap, int32_t len, int32_t err) {
    if (cap == 0) return 0;
    if (err > 0 && err != U_BUF_OVERFLOW_ERR) return 0;
    if (len < 0) return 0;
    size_t want = (size_t)len + 1;
    return want < cap ? want : cap;
}

// ---- Generational slab, alias table, and owned UText side table ----

static const char *tag_close_sym(uint16_t tag) {
    switch (tag) {
    case TAG_ENUM: return "uenum_close"; case TAG_CAL: return "ucal_close";
    case TAG_DATE: return "udat_close"; case TAG_NUM: return "unum_close";
    case TAG_COL: return "ucol_close"; case TAG_CNV: return "ucnv_close";
    case TAG_BRK: return "ubrk_close"; case TAG_NORM: return "unorm2_close";
    case TAG_IDNA: return "uidna_close"; case TAG_LDN: return "uldn_close";
    case TAG_LOCDATA: return "ulocdata_close"; case TAG_RES: return "ures_close";
    case TAG_TRIE: return "ucptrie_close"; case TAG_MTRIE: return "umutablecptrie_close";
    case TAG_SET: return "uset_close"; case TAG_COLELEM: return "ucol_closeElements";
    case TAG_SEARCH: return "usearch_close"; case TAG_MSG: return "umsg_close";
    case TAG_DATPG: return "udatpg_close"; case TAG_FMT: return "ufmt_close";
    case TAG_BIDI: return "ubidi_close"; case TAG_BIDIX: return "ubiditransform_close";
    case TAG_CASEMAP: return "ucasemap_close"; case TAG_CFPOS: return "ucfpos_close";
    case TAG_CNVSEL: return "ucnvsel_close"; case TAG_CSDET: return "ucsdet_close";
    case TAG_DTITV: return "udtitvfmt_close"; case TAG_DTITVRES: return "udtitvfmt_closeResult";
    case TAG_FPOSITER: return "ufieldpositer_close"; case TAG_LISTFMT: return "ulistfmt_close";
    case TAG_LISTRES: return "ulistfmt_closeResult"; case TAG_NUMF: return "unumf_close";
    case TAG_NUMFRES: return "unumf_closeResult"; case TAG_NUMRF: return "unumrf_close";
    case TAG_NUMRFRES: return "unumrf_closeResult"; case TAG_NUMSYS: return "unumsys_close";
    case TAG_PLRULES: return "uplrules_close"; case TAG_REGEX: return "uregex_close";
    case TAG_RELDATE: return "ureldatefmt_close"; case TAG_RELDATERES: return "ureldatefmt_closeResult";
    case TAG_SPOOF: return "uspoof_close"; case TAG_SPOOFRES: return "uspoof_closeCheckResult";
    case TAG_SPREP: return "usprep_close"; case TAG_TRANS: return "utrans_close";
    default: return NULL;
    }
}

static uint16_t close_sym_tag(const char *s) {
    if (!s || s[0] != 'u') return TAG_NONE;
    for (uint16_t t = 1; t <= TAG_TRANS; t++) {
        const char *cs = tag_close_sym(t);
        if (cs && strcmp(cs, s) == 0) return t;
    }
    return TAG_NONE;
}

static bool is_slab_bits(uint64_t h) { return (h & SLAB_MASK) == SLAB_MAGIC && (h & 7u) == 0; }
static uint32_t slab_idx(uint64_t h) { return (uint32_t)((h >> 3) & (ICU_SLAB_CAP - 1u)); }
static uint32_t slab_gen(uint64_t h) { return (uint32_t)((h >> 17) & 0x7FFFFFu); }
static uint64_t slab_encode(uint32_t idx, uint32_t gen) {
    return SLAB_MAGIC | ((uint64_t)(gen & 0x7FFFFFu) << 17) | ((uint64_t)idx << 3);
}

static uint32_t hash_u64(uint64_t x) {
    x ^= x >> 30; x *= UINT64_C(0xBF58476D1CE4E5B9); x ^= x >> 27; return (uint32_t)x;
}

static void alias_set(uint64_t guest, uint64_t slab) {
    if (!guest) return;
    uint32_t mask = ICU_ALIAS_CAP - 1u, h = hash_u64(guest) & mask;
    int32_t first_tomb = -1;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0; i < ICU_ALIAS_CAP; i++) {
        uint32_t k = (h + i) & mask;
        AliasSlot *a = &g_alias[k];
        if (a->state == 0) {
            if (slab) {
                uint32_t dst = first_tomb >= 0 ? (uint32_t)first_tomb : k;
                g_alias[dst].guest = guest; g_alias[dst].slab = slab; g_alias[dst].state = 1;
                g_alias_count++;
            }
            break;
        }
        if (a->state == 2) { if (first_tomb < 0) first_tomb = (int32_t)k; continue; }
        if (a->guest == guest) {
            if (slab) a->slab = slab;
            else { a->state = 2; g_alias_count--; }
            break;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
}

static uint64_t alias_get_locked(uint64_t guest) {
    uint32_t mask = ICU_ALIAS_CAP - 1u, h = hash_u64(guest) & mask;
    for (uint32_t i = 0; i < ICU_ALIAS_CAP; i++) {
        AliasSlot *a = &g_alias[(h + i) & mask];
        if (a->state == 0) return 0;
        if (a->state == 1 && a->guest == guest) return a->slab;
    }
    return 0;
}

static void alias_purge_slab_locked(uint64_t slab) {
    if (!g_alias_count) return;
    for (uint32_t i = 0; i < ICU_ALIAS_CAP; i++) {
        if (g_alias[i].state == 1 && g_alias[i].slab == slab) {
            g_alias[i].state = 2; g_alias_count--;
        }
    }
}

static uint64_t slab_alloc(uint16_t tag, void *ptr, uint8_t owned, void *aux1, void *aux2, void *aux_uset) {
    if (!ptr) return 0;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0; i < ICU_SLAB_CAP; i++) {
        uint32_t idx = (g_slab_next + i) & (ICU_SLAB_CAP - 1u);
        if (idx == 0) continue;
        SlabSlot *s = &g_slab[idx];
        if (!s->live) {
            uint32_t gen = (s->gen + 1u) & 0x7FFFFFu;
            if (gen == 0) gen = 1;
            memset(s, 0, sizeof(*s));
            s->ptr = ptr; s->aux1 = aux1; s->aux2 = aux2; s->aux_uset = aux_uset;
            s->gen = gen; s->tag = tag; s->owned = owned; s->live = 1;
            g_slab_next = (idx + 1u) & (ICU_SLAB_CAP - 1u);
            pthread_mutex_unlock(&g_slab_mu);
            return slab_encode(idx, gen);
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return 0;
}

static uint64_t slab_intern_borrowed(uint16_t tag, void *ptr) {
    if (!ptr) return 0;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 1; i < ICU_SLAB_CAP; i++) {
        SlabSlot *s = &g_slab[i];
        if (s->live && !s->owned && s->tag == tag && s->ptr == ptr) {
            uint64_t h = slab_encode(i, s->gen);
            pthread_mutex_unlock(&g_slab_mu);
            return h;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return slab_alloc(tag, ptr, 0, NULL, NULL, NULL);
}

static uint64_t slab_resolve_h(uint64_t h) {
    if (is_slab_bits(h)) return h;
    if (h >= UINT64_C(0x1C000000) && h < UINT64_C(0x100000000) && g_alias_count) {
        pthread_mutex_lock(&g_slab_mu);
        uint64_t s = alias_get_locked(h);
        pthread_mutex_unlock(&g_slab_mu);
        return s;
    }
    return 0;
}

static void *slab_get(uint64_t h, uint16_t *out_tag, uint8_t *out_owned) {
    uint64_t sh = slab_resolve_h(h);
    if (!sh) return NULL;
    uint32_t idx = slab_idx(sh), gen = slab_gen(sh);
    pthread_mutex_lock(&g_slab_mu);
    SlabSlot *s = &g_slab[idx];
    void *p = (s->live && s->gen == gen) ? s->ptr : NULL;
    if (p) { if (out_tag) *out_tag = s->tag; if (out_owned) *out_owned = s->owned; }
    pthread_mutex_unlock(&g_slab_mu);
    return p;
}

static uint64_t slab_find_raw(uint16_t tag, void *raw) {
    if (!raw) return 0;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 1; i < ICU_SLAB_CAP; i++) {
        if (g_slab[i].live && g_slab[i].tag == tag && g_slab[i].ptr == raw) {
            uint64_t h = slab_encode(i, g_slab[i].gen);
            pthread_mutex_unlock(&g_slab_mu);
            return h;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return 0;
}

static void slab_set_owned(uint64_t h, uint8_t owned) {
    uint64_t sh = slab_resolve_h(h);
    if (!sh) return;
    pthread_mutex_lock(&g_slab_mu);
    SlabSlot *s = &g_slab[slab_idx(sh)];
    if (s->live && s->gen == slab_gen(sh)) s->owned = owned;
    pthread_mutex_unlock(&g_slab_mu);
}

static void *slab_swap_aux1(uint64_t h, void *new_aux) {
    uint64_t sh = slab_resolve_h(h);
    if (!sh) return new_aux;
    pthread_mutex_lock(&g_slab_mu);
    SlabSlot *s = &g_slab[slab_idx(sh)];
    void *old = new_aux;
    if (s->live && s->gen == slab_gen(sh)) { old = s->aux1; s->aux1 = new_aux; }
    pthread_mutex_unlock(&g_slab_mu);
    return old;
}

static void cnv_cb_unref(IcuCnvCb *cb) {
    if (!cb) return;
    pthread_mutex_lock(&g_slab_mu);
    bool drop = (cb->refs > 0) && (--cb->refs == 0);
    pthread_mutex_unlock(&g_slab_mu);
    if (drop) free(cb);
}

static void slab_close(uint64_t h, uint16_t expect_tag) {
    uint64_t sh = slab_resolve_h(h);
    if (!sh) return;
    SlabSlot snap;
    bool ok = false;
    pthread_mutex_lock(&g_slab_mu);
    SlabSlot *s = &g_slab[slab_idx(sh)];
    if (s->live && s->gen == slab_gen(sh) && (expect_tag == 0 || s->tag == expect_tag)) {
        if (!s->owned) { pthread_mutex_unlock(&g_slab_mu); return; }
        snap = *s; s->live = 0; s->ptr = NULL; s->aux1 = s->aux2 = s->aux_uset = s->cb1 = s->cb2 = NULL;
        alias_purge_slab_locked(sh);
        ok = true;
    }
    pthread_mutex_unlock(&g_slab_mu);
    if (!ok) return;
    const char *cs = tag_close_sym(snap.tag);
    void *cfn = cs ? icu_sym(cs) : NULL;
    if (cfn && snap.ptr) FN(void(*)(void*), cfn)(snap.ptr);
    free(snap.aux1);
    free(snap.aux2);
    if (snap.aux_uset) {
        void *uc = icu_sym("uset_close");
        if (uc) FN(void(*)(void*), uc)(snap.aux_uset);
    }
    if (snap.tag == TAG_CNV) {
        cnv_cb_unref((IcuCnvCb*)snap.cb1);
        cnv_cb_unref((IcuCnvCb*)snap.cb2);
    } else {
        free(snap.cb1);
        free(snap.cb2);
    }
}

static void utext_track(uintptr_t p) {
    if (!p) return;
    uint32_t mask = ICU_UTEXT_CAP - 1u, h = hash_u64(p) & mask;
    int32_t tomb = -1;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0; i < ICU_UTEXT_CAP; i++) {
        uint32_t k = (h + i) & mask;
        if (g_utext_st[k] == 0) {
            uint32_t d = tomb >= 0 ? (uint32_t)tomb : k;
            g_utext[d] = p; g_utext_st[d] = 1; break;
        }
        if (g_utext_st[k] == 2) { if (tomb < 0) tomb = (int32_t)k; continue; }
        if (g_utext[k] == p) break;
    }
    pthread_mutex_unlock(&g_slab_mu);
}

static bool utext_untrack(uintptr_t p) {
    if (!p) return false;
    uint32_t mask = ICU_UTEXT_CAP - 1u, h = hash_u64(p) & mask;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0; i < ICU_UTEXT_CAP; i++) {
        uint32_t k = (h + i) & mask;
        if (g_utext_st[k] == 0) { pthread_mutex_unlock(&g_slab_mu); return false; }
        if (g_utext_st[k] == 1 && g_utext[k] == p) { g_utext_st[k] = 2; pthread_mutex_unlock(&g_slab_mu); return true; }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return false;
}

static uint64_t unwrap_p(uint64_t v) {
    if (is_slab_bits(v)) return (uint64_t)(uintptr_t)slab_get(v, NULL, NULL);
    if (v >= UINT64_C(0x1C000000) && v < UINT64_C(0x100000000) && g_alias_count) {
        void *p = slab_get(v, NULL, NULL);
        if (p) return (uint64_t)(uintptr_t)p;
    }
    return v;
}

// ---- Guest callback stack ----

uint64_t aspf_runner_icu_push_guest_cb(aspf_icu_guest_cb_fn fn, uint64_t ctx_h) {
    if (g_cb_depth >= ICU_CB_STACK_MAX) return 0;
    uint32_t d = g_cb_depth++;
    g_cb_stk[d].fn = fn; g_cb_stk[d].ctx_h = ctx_h;
    return (uint64_t)(d + 1u);
}

void aspf_runner_icu_pop_guest_cb(uint64_t token) {
    if (token == 0 || token != (uint64_t)g_cb_depth) return;
    g_cb_depth--;
}

static uint64_t invoke_guest_cb(uint64_t fn_va, uint32_t nargs, const uint64_t *args, bool *ok) {
    if (g_cb_depth == 0 || !fn_va || !g_cb_stk[g_cb_depth - 1].fn) {
        if (ok) *ok = false; return 0;
    }
    CbFrame f = g_cb_stk[g_cb_depth - 1];
    if (ok) *ok = true;
    return f.fn(f.ctx_h, fn_va, nargs, (uint64_t)(uintptr_t)args);
}

// ---- USet serialize / deserialize (bounds are half-open [lo, hi)) ----

static void *uset_build(Rd *r, int32_t *err) {
    int32_t *b = NULL; uint32_t nb = 0;
    if (!rd_i32_alloc(r, &b, &nb)) { *err = U_ILLEGAL_ARG_ERR; return NULL; }
    uint32_t ns = 0;
    if (!rd_u32(r, &ns)) { free(b); *err = U_ILLEGAL_ARG_ERR; return NULL; }
    void *f_open = icu_sym("uset_openEmpty");
    void *f_add_r = icu_sym("uset_addRange");
    void *f_add_s = icu_sym("uset_addString");
    void *f_close = icu_sym("uset_close");
    if (!f_open || !f_add_r || !f_add_s || !f_close) { free(b); *err = U_UNSUP_ERR; return NULL; }
    void *set = FN(void*(*)(void), f_open)();
    if (!set) { free(b); *err = U_MEM_ALLOC_ERR; return NULL; }
    for (uint32_t i = 0; i + 1 < nb; i += 2) {
        if (b[i] < b[i + 1]) FN(void(*)(void*, int32_t, int32_t), f_add_r)(set, b[i], b[i + 1] - 1);
    }
    free(b);
    for (uint32_t i = 0; i < ns; i++) {
        uint16_t *u = NULL; uint32_t ul = 0;
        if (!rd_u16_alloc(r, &u, &ul, false, NULL, false)) {
            FN(void(*)(void*), f_close)(set); *err = U_ILLEGAL_ARG_ERR; return NULL;
        }
        if (ul) FN(void(*)(void*, const uint16_t*, int32_t), f_add_s)(set, u, (int32_t)ul);
        free(u);
    }
    return set;
}

static int32_t uset_dump(const void *set, Wr *w, int32_t *err) {
    void *f_cnt = icu_sym("uset_getItemCount");
    void *f_item = icu_sym("uset_getItem");
    if (!f_cnt || !f_item) return ASPF_ICU_NOT_SUPPORTED;
    int32_t cnt = set ? FN(int32_t(*)(const void*), f_cnt)(set) : 0;
    Wr wb = {0}, ws = {0};
    uint32_t nb = 0, ns = 0;
    uint16_t stack_buf[64];
    for (int32_t i = 0; i < cnt; i++) {
        int32_t st = 0, en = 0, e = 0;
        int32_t sl = FN(int32_t(*)(const void*, int32_t, int32_t*, int32_t*, uint16_t*, int32_t, int32_t*), f_item)(
            set, i, &st, &en, stack_buf, 64, &e);
        if (sl == 0) {
            uint32_t lo = (uint32_t)st, hi = (uint32_t)(en + 1);
            wr_u32(&wb, lo); wr_u32(&wb, hi); nb += 2;
        } else if (sl > 0) {
            if (sl <= 64 && e <= 0) {
                wr_lp16(&ws, stack_buf, (uint32_t)sl); ns++;
            } else {
                uint16_t *hb = (uint16_t*)malloc((size_t)sl * 2);
                if (!hb) { free(wb.p); free(ws.p); return ASPF_ICU_UNAVAILABLE; }
                e = 0;
                int32_t sl2 = FN(int32_t(*)(const void*, int32_t, int32_t*, int32_t*, uint16_t*, int32_t, int32_t*), f_item)(
                    set, i, &st, &en, hb, sl, &e);
                if (sl2 > 0 && e <= 0) { wr_lp16(&ws, hb, (uint32_t)sl2); ns++; }
                else if (e > 0) *err = e;
                free(hb);
            }
        }
    }
    wr_u32(w, nb); wr_raw(w, wb.p, wb.len);
    wr_u32(w, ns); wr_raw(w, ws.p, ws.len);
    if (wb.oom || ws.oom) w->oom = 1;
    free(wb.p); free(ws.p);
    return ASPF_ICU_OK;
}

// ---- UBool / uint8 / int8 / tag classifiers for IcuCoreHost ----

static int ret_width_core(const char *s) { // 0=i32, 1=ubool, 2=u8, 3=i8
    if (strncmp(s, "u_is", 4) == 0 || strcmp(s, "u_hasBinaryProperty") == 0
        || strcmp(s, "u_stringHasBinaryProperty") == 0 || strcmp(s, "uscript_isCased") == 0
        || strcmp(s, "uscript_isRightToLeft") == 0 || strcmp(s, "uscript_breaksBetweenLetters") == 0
        || strcmp(s, "uscript_hasScript") == 0 || strcmp(s, "uloc_isRightToLeft") == 0
        || strcmp(s, "ures_hasNext") == 0 || strcmp(s, "ulocdata_getNoSubstitute") == 0
        || strcmp(s, "ubrk_isBoundary") == 0 || strcmp(s, "ucal_isSet") == 0
        || strcmp(s, "ucal_inDaylightTime") == 0 || strcmp(s, "ucal_isWeekend") == 0
        || strcmp(s, "unorm2_hasBoundaryBefore") == 0 || strcmp(s, "unorm2_hasBoundaryAfter") == 0
        || strcmp(s, "unorm2_isInert") == 0 || strcmp(s, "unorm2_isNormalized") == 0
        || strcmp(s, "uregion_areEqual") == 0 || strcmp(s, "uregion_contains") == 0) return 1;
    if (strcmp(s, "u_getCombiningClass") == 0 || strcmp(s, "unorm2_getCombiningClass") == 0) return 2;
    if (strcmp(s, "u_charType") == 0 || strcmp(s, "ucnv_getMaxCharSize") == 0
        || strcmp(s, "ucnv_getMinCharSize") == 0) return 3;
    return 0;
}

static uint16_t core_open_tag(const char *s, uint8_t *owned) {
    *owned = 1;
    if (strncmp(s, "unorm2_get", 10) == 0) { *owned = 0; return TAG_NORM; }
    if (strcmp(s, "ugender_getInstance") == 0) { *owned = 0; return TAG_GENDER; }
    if (strcmp(s, "u_getIntPropertyMap") == 0) { *owned = 0; return TAG_CPMAP; }
    if (strcmp(s, "uregion_getRegionFromCode") == 0 || strcmp(s, "uregion_getRegionFromNumericCode") == 0
        || strcmp(s, "uregion_getContainingRegion") == 0 || strcmp(s, "uregion_getContainingRegionOfType") == 0) {
        *owned = 0; return TAG_REGION;
    }
    if (strcmp(s, "udat_getCalendar") == 0) { *owned = 0; return TAG_CAL; }
    if (strcmp(s, "udat_getNumberFormat") == 0) { *owned = 0; return TAG_NUM; }
    if (strcmp(s, "ures_openAvailableLocales") == 0 || strcmp(s, "uloc_openAvailableByType") == 0
        || strcmp(s, "uloc_openKeywords") == 0 || strcmp(s, "uregion_getAvailable") == 0
        || strcmp(s, "uregion_getContainedRegions") == 0 || strcmp(s, "uregion_getContainedRegionsOfType") == 0
        || strcmp(s, "uregion_getPreferredValues") == 0) return TAG_ENUM;
    if (strncmp(s, "uidna_", 6) == 0) return TAG_IDNA;
    if (strncmp(s, "umutablecptrie_build", 20) == 0) return TAG_TRIE;
    if (strncmp(s, "umutablecptrie_", 15) == 0) return TAG_MTRIE;
    if (strncmp(s, "ucnv_", 5) == 0) return TAG_CNV;
    if (strcmp(s, "ucol_openElements") == 0) return TAG_COLELEM;
    if (strncmp(s, "ucol_", 5) == 0) return TAG_COL;
    if (strncmp(s, "udatpg_", 7) == 0) return TAG_DATPG;
    if (strncmp(s, "udat_", 5) == 0) return TAG_DATE;
    if (strncmp(s, "ucal_", 5) == 0) return TAG_CAL;
    if (strncmp(s, "unum_", 5) == 0) return TAG_NUM;
    if (strncmp(s, "ulocdata_", 9) == 0) return TAG_LOCDATA;
    if (strncmp(s, "uldn_", 5) == 0) return TAG_LDN;
    if (strncmp(s, "ures_", 5) == 0) return TAG_RES;
    return TAG_NONE;
}

typedef struct { int32_t code; int found; char name[256]; } CharNameCap;
static int8_t char_name_cb(void *ctx, int32_t code, int32_t choice, const char *name, int32_t len) {
    (void)choice;
    CharNameCap *c = (CharNameCap*)ctx;
    c->code = code; c->found = 1;
    size_t n = (len >= 0 && (size_t)len < sizeof(c->name) - 1) ? (size_t)len : (name ? strlen(name) : 0);
    if (n >= sizeof(c->name)) n = sizeof(c->name) - 1;
    if (name && n) memcpy(c->name, name, n);
    c->name[n] = '\0';
    return 0;
}

#define ASPF_ICU_BRIDGE_INTERNAL 1
#include "icu_bridge_core.h"
#undef ASPF_ICU_BRIDGE_INTERNAL

static const char *const k_sigs[149] = {
    "->i32", "->p", "->u16",
    "i32,i32,p->i64", "i32,i32,p->p", "i32,p,i32,p->i32",
    "i32,p,p,i32,p,i32,p->i32", "i32,p,p,p->p", "i32,p->p",
    "i32->i32", "i32->p", "i64,i32,p->i64",
    "p,f64,f64,p,i32,p,p->i32", "p,f64,f64,p,p->v", "p,f64,f64,p->i8",
    "p,f64,i32,p,i32,p->i32", "p,f64,i32,p,p->v", "p,f64,p,i32,p,p->i32",
    "p,f64,p,i32,p->i32", "p,f64,p,p->v", "p,i32,i32,i32,i32,p->v",
    "p,i32,i32,i32,p,p,p->p", "p,i32,i32,i32,p,p->p", "p,i32,i32,p,i32,p,p->p",
    "p,i32,i32,p,i32,p->i32", "p,i32,i32,p,i32,p->v", "p,i32,i32,p,p,p->v",
    "p,i32,i32,p,p->v", "p,i32,i32,p->i32", "p,i32,i32,p->i8",
    "p,i32,i32,p->p", "p,i32,i32,p->v", "p,i32,i8,p->v",
    "p,i32,p,i32,p,i32,p->i32", "p,i32,p,i32,p,p,p->p", "p,i32,p,i32,p,p->i32",
    "p,i32,p,i32,p,p->p", "p,i32,p,i32,p->i32", "p,i32,p,i32,p->p",
    "p,i32,p,i32,p->v", "p,i32,p,i32->i32", "p,i32,p,i32->v",
    "p,i32,p,p,i32,p->i32", "p,i32,p,p,p,p->i32", "p,i32,p,p,p,p->v",
    "p,i32,p,p,p->p", "p,i32,p,p->i32", "p,i32,p,p->i8",
    "p,i32,p,p->p", "p,i32,p,p->v", "p,i32,p->f64",
    "p,i32,p->i32", "p,i32,p->i64", "p,i32,p->i8",
    "p,i32,p->p", "p,i32,p->v", "p,i32,u32,p,p->p",
    "p,i32->i32", "p,i32->i8", "p,i32->u8",
    "p,i32->v", "p,i64,i64,i64,i8,p->v", "p,i64,i64,i64,p->v",
    "p,i64,i64,p,i32,p->i32", "p,i64,i64,p->v", "p,i64,p,p->v",
    "p,i64,p->i8", "p,i64,p->v", "p,i64->i32",
    "p,i64->v", "p,i8,p,i32,p,p->v", "p,i8,p,i32,p->i32",
    "p,i8,p,p->p", "p,i8,p->v", "p,i8->i8",
    "p,i8->v", "p,p,i32,i32,p,i32,p->i32", "p,p,i32,i32,p->p",
    "p,p,i32,i32,p->v", "p,p,i32,i8,p,i32,p,p->i32", "p,p,i32,p,i32,i32,p,i32,p->i32",
    "p,p,i32,p,i32,i32,p,p->i32", "p,p,i32,p,i32,p,i32,p->i32", "p,p,i32,p,i32,p,p->i32",
    "p,p,i32,p,i32,p,p->v", "p,p,i32,p,i32,p->i32", "p,p,i32,p,i32,p->p",
    "p,p,i32,p,i32,p->v", "p,p,i32,p,i32,u8,i32,u8,i32,i32,u32,p->u32", "p,p,i32,p,p,i32,p->i32",
    "p,p,i32,p,p,p->i32", "p,p,i32,p,p,p->p", "p,p,i32,p,p->i32",
    "p,p,i32,p,p->v", "p,p,i32,p->i32", "p,p,i32,p->p",
    "p,p,i32,p->v", "p,p,i32,u16,p->i32", "p,p,i32,u32,p->i32",
    "p,p,i32,u8,p,p->v", "p,p,i32->v", "p,p,i64,p->p",
    "p,p,i8,i8,p->p", "p,p,i8,p->p", "p,p,i8,p->v",
    "p,p,p,i32,i32,i32,p->v", "p,p,p,i32,i32,p,p->v", "p,p,p,i32,i32,p->v",
    "p,p,p,i32,p,i32,p->i32", "p,p,p,i32,p,p->i32", "p,p,p,i32,p,p->p",
    "p,p,p,i32,p,p->v", "p,p,p,i32,p->i32", "p,p,p,i32,p->v",
    "p,p,p,i8,p->v", "p,p,p,p,p,p,i8,p->v", "p,p,p,p,p,p,p,p,p,p,i8,i8,p->v",
    "p,p,p,p,p,p->p", "p,p,p,p->i32", "p,p,p,p->p",
    "p,p,p,p->v", "p,p,p->i32", "p,p,p->i8",
    "p,p,p->p", "p,p,p->v", "p,p->f64",
    "p,p->i32", "p,p->i64", "p,p->i8",
    "p,p->p", "p,p->u16", "p,p->u32",
    "p,p->v", "p,u16,p->p", "p,u16->p",
    "p,u32,p,i32,p,i32,p->i32", "p,u32,p,p->p", "p,u32,p->p",
    "p,u32,p->v", "p,u32->v", "p->i32",
    "p->i64", "p->i8", "p->p",
    "p->u32", "p->u8", "p->v",
    "u16,p->p", "u32,p->p",
};

static int find_sig(const char *s) {
    int lo = 0, hi = 148;
    while (lo <= hi) {
        int mid = (lo + hi) >> 1;
        int c = strcmp(s, k_sigs[mid]);
        if (c == 0) return mid;
        if (c < 0) hi = mid - 1; else lo = mid + 1;
    }
    return -1;
}

static void invoke_sig_lo(int sid, void *fn, const uint64_t a[13], double f0, double f1, uint64_t *ru, uint64_t *rf) {
    (void)f0; (void)f1; (void)ru; (void)rf;
    #define P(i) ((void*)(uintptr_t)a[i])
    switch (sid) {
    case 0: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void))(uintptr_t)fn)(); break; }
    case 1: { *ru=(uint64_t)(uintptr_t)((void*(*)(void))(uintptr_t)fn)(); break; }
    case 2: { *ru=(uint64_t)((uint16_t(*)(void))(uintptr_t)fn)(); break; }
    case 3: { *ru=(uint64_t)((int64_t(*)(int32_t,int32_t,void*))(uintptr_t)fn)((int32_t)a[0],(int32_t)a[1],P(2)); break; }
    case 4: { *ru=(uint64_t)(uintptr_t)((void*(*)(int32_t,int32_t,void*))(uintptr_t)fn)((int32_t)a[0],(int32_t)a[1],P(2)); break; }
    case 5: { *ru=(uint64_t)(uint32_t)((int32_t(*)(int32_t,void*,int32_t,void*))(uintptr_t)fn)((int32_t)a[0],P(1),(int32_t)a[2],P(3)); break; }
    case 6: { *ru=(uint64_t)(uint32_t)((int32_t(*)(int32_t,void*,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)((int32_t)a[0],P(1),P(2),(int32_t)a[3],P(4),(int32_t)a[5],P(6)); break; }
    case 7: { *ru=(uint64_t)(uintptr_t)((void*(*)(int32_t,void*,void*,void*))(uintptr_t)fn)((int32_t)a[0],P(1),P(2),P(3)); break; }
    case 8: { *ru=(uint64_t)(uintptr_t)((void*(*)(int32_t,void*))(uintptr_t)fn)((int32_t)a[0],P(1)); break; }
    case 9: { *ru=(uint64_t)(uint32_t)((int32_t(*)(int32_t))(uintptr_t)fn)((int32_t)a[0]); break; }
    case 10: { *ru=(uint64_t)(uintptr_t)((void*(*)(int32_t))(uintptr_t)fn)((int32_t)a[0]); break; }
    case 11: { *ru=(uint64_t)((int64_t(*)(int64_t,int32_t,void*))(uintptr_t)fn)((int64_t)a[0],(int32_t)a[1],P(2)); break; }
    case 12: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,double,double,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),f0,f1,P(3),(int32_t)a[4],P(5),P(6)); break; }
    case 13: { ((void(*)(void*,double,double,void*,void*))(uintptr_t)fn)(P(0),f0,f1,P(3),P(4)); break; }
    case 14: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,double,double,void*))(uintptr_t)fn)(P(0),f0,f1,P(3)); break; }
    case 15: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,double,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),f0,(int32_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 16: { ((void(*)(void*,double,int32_t,void*,void*))(uintptr_t)fn)(P(0),f0,(int32_t)a[2],P(3),P(4)); break; }
    case 17: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,double,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),f0,P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 18: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,double,void*,int32_t,void*))(uintptr_t)fn)(P(0),f0,P(2),(int32_t)a[3],P(4)); break; }
    case 19: { ((void(*)(void*,double,void*,void*))(uintptr_t)fn)(P(0),f0,P(2),P(3)); break; }
    case 20: { ((void(*)(void*,int32_t,int32_t,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],(int32_t)a[3],(int32_t)a[4],P(5)); break; }
    case 21: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,int32_t,int32_t,void*,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],(int32_t)a[3],P(4),P(5),P(6)); break; }
    case 22: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,int32_t,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],(int32_t)a[3],P(4),P(5)); break; }
    case 23: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,int32_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3),(int32_t)a[4],P(5),P(6)); break; }
    case 24: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 25: { ((void(*)(void*,int32_t,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 26: { ((void(*)(void*,int32_t,int32_t,void*,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3),P(4),P(5)); break; }
    case 27: { ((void(*)(void*,int32_t,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3),P(4)); break; }
    case 28: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3)); break; }
    case 29: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3)); break; }
    case 30: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3)); break; }
    case 31: { ((void(*)(void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int32_t)a[2],P(3)); break; }
    case 32: { ((void(*)(void*,int32_t,int8_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(int8_t)a[2],P(3)); break; }
    case 33: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4),(int32_t)a[5],P(6)); break; }
    case 34: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,void*,int32_t,void*,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4),P(5),P(6)); break; }
    case 35: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 36: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 37: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4)); break; }
    case 38: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4)); break; }
    case 39: { ((void(*)(void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3],P(4)); break; }
    case 40: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,int32_t))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3]); break; }
    case 41: { ((void(*)(void*,int32_t,void*,int32_t))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),(int32_t)a[3]); break; }
    case 42: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3),(int32_t)a[4],P(5)); break; }
    case 43: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,void*,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3),P(4),P(5)); break; }
    case 44: { ((void(*)(void*,int32_t,void*,void*,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3),P(4),P(5)); break; }
    case 45: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,void*,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3),P(4)); break; }
    case 46: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3)); break; }
    case 47: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3)); break; }
    case 48: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3)); break; }
    case 49: { ((void(*)(void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2),P(3)); break; }
    case 50: { double _r=((double(*)(void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2));memcpy(rf,&_r,8); break; }
    case 51: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2)); break; }
    case 52: { *ru=(uint64_t)((int64_t(*)(void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2)); break; }
    case 53: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2)); break; }
    case 54: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2)); break; }
    case 55: { ((void(*)(void*,int32_t,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],P(2)); break; }
    case 56: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int32_t,uint32_t,void*,void*))(uintptr_t)fn)(P(0),(int32_t)a[1],(uint32_t)a[2],P(3),P(4)); break; }
    case 57: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int32_t))(uintptr_t)fn)(P(0),(int32_t)a[1]); break; }
    case 58: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,int32_t))(uintptr_t)fn)(P(0),(int32_t)a[1]); break; }
    case 59: { *ru=(uint64_t)((uint8_t(*)(void*,int32_t))(uintptr_t)fn)(P(0),(int32_t)a[1]); break; }
    case 60: { ((void(*)(void*,int32_t))(uintptr_t)fn)(P(0),(int32_t)a[1]); break; }
    case 61: { ((void(*)(void*,int64_t,int64_t,int64_t,int8_t,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],(int64_t)a[2],(int64_t)a[3],(int8_t)a[4],P(5)); break; }
    case 62: { ((void(*)(void*,int64_t,int64_t,int64_t,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],(int64_t)a[2],(int64_t)a[3],P(4)); break; }
    case 63: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int64_t,int64_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],(int64_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 64: { ((void(*)(void*,int64_t,int64_t,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],(int64_t)a[2],P(3)); break; }
    case 65: { ((void(*)(void*,int64_t,void*,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],P(2),P(3)); break; }
    case 66: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,int64_t,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],P(2)); break; }
    case 67: { ((void(*)(void*,int64_t,void*))(uintptr_t)fn)(P(0),(int64_t)a[1],P(2)); break; }
    case 68: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int64_t))(uintptr_t)fn)(P(0),(int64_t)a[1]); break; }
    case 69: { ((void(*)(void*,int64_t))(uintptr_t)fn)(P(0),(int64_t)a[1]); break; }
    case 70: { ((void(*)(void*,int8_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),(int8_t)a[1],P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 71: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,int8_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(int8_t)a[1],P(2),(int32_t)a[3],P(4)); break; }
    case 72: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,int8_t,void*,void*))(uintptr_t)fn)(P(0),(int8_t)a[1],P(2),P(3)); break; }
    case 73: { ((void(*)(void*,int8_t,void*))(uintptr_t)fn)(P(0),(int8_t)a[1],P(2)); break; }
    case 74: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,int8_t))(uintptr_t)fn)(P(0),(int8_t)a[1]); break; }
    default: break;
    }
}

static void invoke_sig_hi(int sid, void *fn, const uint64_t a[13], uint64_t *ru, uint64_t *rf) {
    (void)ru; (void)rf;
    switch (sid) {
    case 75: { ((void(*)(void*,int8_t))(uintptr_t)fn)(P(0),(int8_t)a[1]); break; }
    case 76: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(int32_t)a[3],P(4),(int32_t)a[5],P(6)); break; }
    case 77: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(int32_t)a[3],P(4)); break; }
    case 78: { ((void(*)(void*,void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(int32_t)a[3],P(4)); break; }
    case 79: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,int8_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(int8_t)a[3],P(4),(int32_t)a[5],P(6),P(7)); break; }
    case 80: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,int32_t,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],(int32_t)a[5],P(6),(int32_t)a[7],P(8)); break; }
    case 81: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,int32_t,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],(int32_t)a[5],P(6),P(7)); break; }
    case 82: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],P(5),(int32_t)a[6],P(7)); break; }
    case 83: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],P(5),P(6)); break; }
    case 84: { ((void(*)(void*,void*,int32_t,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],P(5),P(6)); break; }
    case 85: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 86: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 87: { ((void(*)(void*,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],P(5)); break; }
    case 88: { *ru=(uint64_t)((uint32_t(*)(void*,void*,int32_t,void*,int32_t,uint8_t,int32_t,uint8_t,int32_t,int32_t,uint32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),(int32_t)a[4],(uint8_t)a[5],(int32_t)a[6],(uint8_t)a[7],(int32_t)a[8],(int32_t)a[9],(uint32_t)a[10],P(11)); break; }
    case 89: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),P(4),(int32_t)a[5],P(6)); break; }
    case 90: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),P(4),P(5)); break; }
    case 91: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int32_t,void*,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),P(4),P(5)); break; }
    case 92: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),P(4)); break; }
    case 93: { ((void(*)(void*,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3),P(4)); break; }
    case 94: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3)); break; }
    case 95: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3)); break; }
    case 96: { ((void(*)(void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],P(3)); break; }
    case 97: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,uint16_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(uint16_t)a[3],P(4)); break; }
    case 98: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,int32_t,uint32_t,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(uint32_t)a[3],P(4)); break; }
    case 99: { ((void(*)(void*,void*,int32_t,uint8_t,void*,void*))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2],(uint8_t)a[3],P(4),P(5)); break; }
    case 100: { ((void(*)(void*,void*,int32_t))(uintptr_t)fn)(P(0),P(1),(int32_t)a[2]); break; }
    case 101: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int64_t,void*))(uintptr_t)fn)(P(0),P(1),(int64_t)a[2],P(3)); break; }
    case 102: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int8_t,int8_t,void*))(uintptr_t)fn)(P(0),P(1),(int8_t)a[2],(int8_t)a[3],P(4)); break; }
    case 103: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,int8_t,void*))(uintptr_t)fn)(P(0),P(1),(int8_t)a[2],P(3)); break; }
    case 104: { ((void(*)(void*,void*,int8_t,void*))(uintptr_t)fn)(P(0),P(1),(int8_t)a[2],P(3)); break; }
    case 105: { ((void(*)(void*,void*,void*,int32_t,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],(int32_t)a[4],(int32_t)a[5],P(6)); break; }
    case 106: { ((void(*)(void*,void*,void*,int32_t,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],(int32_t)a[4],P(5),P(6)); break; }
    case 107: { ((void(*)(void*,void*,void*,int32_t,int32_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],(int32_t)a[4],P(5)); break; }
    case 108: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],P(4),(int32_t)a[5],P(6)); break; }
    case 109: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 110: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 111: { ((void(*)(void*,void*,void*,int32_t,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],P(4),P(5)); break; }
    case 112: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],P(4)); break; }
    case 113: { ((void(*)(void*,void*,void*,int32_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int32_t)a[3],P(4)); break; }
    case 114: { ((void(*)(void*,void*,void*,int8_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),(int8_t)a[3],P(4)); break; }
    case 115: { ((void(*)(void*,void*,void*,void*,void*,void*,int8_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),P(3),P(4),P(5),(int8_t)a[6],P(7)); break; }
    case 116: { ((void(*)(void*,void*,void*,void*,void*,void*,void*,void*,void*,void*,int8_t,int8_t,void*))(uintptr_t)fn)(P(0),P(1),P(2),P(3),P(4),P(5),P(6),P(7),P(8),P(9),(int8_t)a[10],(int8_t)a[11],P(12)); break; }
    case 117: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,void*,void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),P(3),P(4),P(5)); break; }
    case 118: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),P(3)); break; }
    case 119: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),P(3)); break; }
    case 120: { ((void(*)(void*,void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2),P(3)); break; }
    case 121: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2)); break; }
    case 122: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2)); break; }
    case 123: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2)); break; }
    case 124: { ((void(*)(void*,void*,void*))(uintptr_t)fn)(P(0),P(1),P(2)); break; }
    case 125: { double _r=((double(*)(void*,void*))(uintptr_t)fn)(P(0),P(1));memcpy(rf,&_r,8); break; }
    case 126: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 127: { *ru=(uint64_t)((int64_t(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 128: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 129: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 130: { *ru=(uint64_t)((uint16_t(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 131: { *ru=(uint64_t)((uint32_t(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 132: { ((void(*)(void*,void*))(uintptr_t)fn)(P(0),P(1)); break; }
    case 133: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,uint16_t,void*))(uintptr_t)fn)(P(0),(uint16_t)a[1],P(2)); break; }
    case 134: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,uint16_t))(uintptr_t)fn)(P(0),(uint16_t)a[1]); break; }
    case 135: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*,uint32_t,void*,int32_t,void*,int32_t,void*))(uintptr_t)fn)(P(0),(uint32_t)a[1],P(2),(int32_t)a[3],P(4),(int32_t)a[5],P(6)); break; }
    case 136: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,uint32_t,void*,void*))(uintptr_t)fn)(P(0),(uint32_t)a[1],P(2),P(3)); break; }
    case 137: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*,uint32_t,void*))(uintptr_t)fn)(P(0),(uint32_t)a[1],P(2)); break; }
    case 138: { ((void(*)(void*,uint32_t,void*))(uintptr_t)fn)(P(0),(uint32_t)a[1],P(2)); break; }
    case 139: { ((void(*)(void*,uint32_t))(uintptr_t)fn)(P(0),(uint32_t)a[1]); break; }
    case 140: { *ru=(uint64_t)(uint32_t)((int32_t(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 141: { *ru=(uint64_t)((int64_t(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 142: { *ru=(uint64_t)(int64_t)((int8_t(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 143: { *ru=(uint64_t)(uintptr_t)((void*(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 144: { *ru=(uint64_t)((uint32_t(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 145: { *ru=(uint64_t)((uint8_t(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 146: { ((void(*)(void*))(uintptr_t)fn)(P(0)); break; }
    case 147: { *ru=(uint64_t)(uintptr_t)((void*(*)(uint16_t,void*))(uintptr_t)fn)((uint16_t)a[0],P(1)); break; }
    case 148: { *ru=(uint64_t)(uintptr_t)((void*(*)(uint32_t,void*))(uintptr_t)fn)((uint32_t)a[0],P(1)); break; }
    default: break;
    }
    #undef P
}

static void invoke_sig(int sid, void *fn, const uint64_t a[13], double f0, double f1, uint64_t *ru, uint64_t *rf) {
    if (sid < 75) invoke_sig_lo(sid, fn, a, f0, f1, ru, rf);
    else invoke_sig_hi(sid, fn, a, ru, rf);
}

static bool is_utext_open(const char *s, int *dest_idx) {
    if (strcmp(s, "utext_openUChars") == 0 || strcmp(s, "utext_openUTF8") == 0
        || strcmp(s, "utext_clone") == 0) { *dest_idx = 0; return true; }
    if (strcmp(s, "uregex_getUText") == 0 || strcmp(s, "uregex_appendTailUText") == 0) { *dest_idx = 1; return true; }
    if (strcmp(s, "uregex_groupUText") == 0) { *dest_idx = 2; return true; }
    if (strcmp(s, "uregex_patternUText") == 0) { *dest_idx = -1; return true; }
    return false;
}

// 0=raw ptr, 1=owned slab, 2=borrowed slab (interned)
static int b_ret_kind(const char *s, uint16_t *tag) {
    *tag = TAG_NONE;
    if (strncmp(s, "ubidi_open", 10) == 0) { *tag = TAG_BIDI; return 1; }
    if (strcmp(s, "ubiditransform_open") == 0) { *tag = TAG_BIDIX; return 1; }
    if (strcmp(s, "ubrk_clone") == 0 || strncmp(s, "ubrk_open", 9) == 0 || strcmp(s, "ubrk_safeClone") == 0) { *tag = TAG_BRK; return 1; }
    if (strcmp(s, "ucasemap_getBreakIterator") == 0 || strcmp(s, "usearch_getBreakIterator") == 0) { *tag = TAG_BRK; return 2; }
    if (strcmp(s, "ucal_open") == 0) { *tag = TAG_CAL; return 1; }
    if (strcmp(s, "ucal_getKeywordValuesForLocale") == 0 || strcmp(s, "ucal_openCountryTimeZones") == 0
        || strcmp(s, "ucal_openTimeZoneIDEnumeration") == 0 || strcmp(s, "ucal_openTimeZones") == 0
        || strcmp(s, "ucnv_openAllNames") == 0 || strcmp(s, "ucnv_openStandardNames") == 0
        || strcmp(s, "ucnvsel_selectForString") == 0 || strcmp(s, "ucnvsel_selectForUTF8") == 0
        || strncmp(s, "ucol_getKeyword", 15) == 0 || strcmp(s, "ucol_openAvailableLocales") == 0
        || strcmp(s, "ucsdet_getAllDetectableCharsets") == 0 || strcmp(s, "ucurr_getKeywordValuesForLocale") == 0
        || strcmp(s, "ucurr_openISOCurrencies") == 0 || strcmp(s, "udatpg_openBaseSkeletons") == 0
        || strcmp(s, "udatpg_openSkeletons") == 0 || strcmp(s, "unumsys_openAvailableNames") == 0
        || strcmp(s, "uplrules_getKeywords") == 0 || strcmp(s, "utrans_openIDs") == 0) { *tag = TAG_ENUM; return 1; }
    if (strcmp(s, "ucasemap_open") == 0) { *tag = TAG_CASEMAP; return 1; }
    if (strcmp(s, "ucfpos_open") == 0) { *tag = TAG_CFPOS; return 1; }
    if (strcmp(s, "ucnv_open") == 0 || strcmp(s, "ucnv_openCCSID") == 0 || strcmp(s, "ucnv_openPackage") == 0) { *tag = TAG_CNV; return 1; }
    if (strncmp(s, "ucnvsel_open", 12) == 0) { *tag = TAG_CNVSEL; return 1; }
    if (strcmp(s, "ucol_openElements") == 0) { *tag = TAG_COLELEM; return 1; }
    if (strcmp(s, "ucol_clone") == 0 || strcmp(s, "ucol_open") == 0 || strcmp(s, "ucol_openBinary") == 0
        || strcmp(s, "ucol_openRules") == 0 || strcmp(s, "ucol_openFromShortString") == 0 || strcmp(s, "ucol_safeClone") == 0) { *tag = TAG_COL; return 1; }
    if (strcmp(s, "usearch_getCollator") == 0) { *tag = TAG_COL; return 2; }
    if (strcmp(s, "ucol_getTailoredSet") == 0 || strcmp(s, "uset_openEmpty") == 0 || strcmp(s, "utrans_getSourceSet") == 0) { *tag = TAG_SET; return 1; }
    if (strcmp(s, "uspoof_getAllowedChars") == 0 || strcmp(s, "uspoof_getCheckResultNumerics") == 0
        || strcmp(s, "uspoof_getInclusionSet") == 0 || strcmp(s, "uspoof_getRecommendedSet") == 0) { *tag = TAG_SET; return 2; }
    if (strcmp(s, "ucsdet_open") == 0) { *tag = TAG_CSDET; return 1; }
    if (strcmp(s, "udat_getNumberFormatForField") == 0) { *tag = TAG_NUM; return 2; }
    if (strcmp(s, "udatpg_clone") == 0 || strcmp(s, "udatpg_open") == 0 || strcmp(s, "udatpg_openEmpty") == 0) { *tag = TAG_DATPG; return 1; }
    if (strcmp(s, "udtitvfmt_open") == 0) { *tag = TAG_DTITV; return 1; }
    if (strcmp(s, "udtitvfmt_openResult") == 0) { *tag = TAG_DTITVRES; return 1; }
    if (strcmp(s, "ufieldpositer_open") == 0) { *tag = TAG_FPOSITER; return 1; }
    if (strcmp(s, "ufmt_open") == 0 || strcmp(s, "unum_parseToUFormattable") == 0) { *tag = TAG_FMT; return 1; }
    if (strcmp(s, "ufmt_getArrayItemByIndex") == 0 || strcmp(s, "ufmt_getObject") == 0) { *tag = TAG_FMT; return 2; }
    if (strcmp(s, "ulistfmt_open") == 0 || strcmp(s, "ulistfmt_openForType") == 0) { *tag = TAG_LISTFMT; return 1; }
    if (strcmp(s, "ulistfmt_openResult") == 0) { *tag = TAG_LISTRES; return 1; }
    if (strcmp(s, "umsg_clone") == 0 || strcmp(s, "umsg_open") == 0) { *tag = TAG_MSG; return 1; }
    if (strcmp(s, "unumf_openResult") == 0) { *tag = TAG_NUMFRES; return 1; }
    if (strncmp(s, "unumf_open", 10) == 0) { *tag = TAG_NUMF; return 1; }
    if (strcmp(s, "unumrf_openResult") == 0) { *tag = TAG_NUMRFRES; return 1; }
    if (strncmp(s, "unumrf_open", 11) == 0) { *tag = TAG_NUMRF; return 1; }
    if (strcmp(s, "unumsys_open") == 0 || strcmp(s, "unumsys_openByName") == 0) { *tag = TAG_NUMSYS; return 1; }
    if (strcmp(s, "uplrules_open") == 0 || strcmp(s, "uplrules_openForType") == 0) { *tag = TAG_PLRULES; return 1; }
    if (strcmp(s, "uregex_clone") == 0 || strcmp(s, "uregex_open") == 0 || strcmp(s, "uregex_openC") == 0 || strcmp(s, "uregex_openUText") == 0) { *tag = TAG_REGEX; return 1; }
    if (strcmp(s, "ureldatefmt_open") == 0) { *tag = TAG_RELDATE; return 1; }
    if (strcmp(s, "ureldatefmt_openResult") == 0) { *tag = TAG_RELDATERES; return 1; }
    if (strcmp(s, "ures_openDirect") == 0 || strcmp(s, "ures_getByIndex") == 0 || strcmp(s, "ures_getByKey") == 0) { *tag = TAG_RES; return 1; }
    if (strcmp(s, "usearch_open") == 0 || strcmp(s, "usearch_openFromCollator") == 0) { *tag = TAG_SEARCH; return 1; }
    if (strcmp(s, "uspoof_openCheckResult") == 0) { *tag = TAG_SPOOFRES; return 1; }
    if (strcmp(s, "uspoof_clone") == 0 || strncmp(s, "uspoof_open", 11) == 0) { *tag = TAG_SPOOF; return 1; }
    if (strncmp(s, "usprep_open", 11) == 0) { *tag = TAG_SPREP; return 1; }
    if (strcmp(s, "utrans_clone") == 0 || strcmp(s, "utrans_openInverse") == 0 || strcmp(s, "utrans_openU") == 0) { *tag = TAG_TRANS; return 1; }
    if (strstr(s, "resultAsValue") != NULL) { *tag = TAG_FMTVAL; return 2; }
    return 0;
}

// ---- Callback trampolines ----

static int32_t bidi_class_tramp(const void *ctx, int32_t cp) {
    const IcuAuxCb *cb = (const IcuAuxCb*)ctx;
    if (!cb || !cb->guest_fn) return 10; // U_OTHER_NEUTRAL
    uint64_t ga[2] = { cb->guest_ctx, (uint64_t)(uint32_t)cp };
    bool ok = false; uint64_t r = invoke_guest_cb(cb->guest_fn, 2, ga, &ok);
    return ok ? (int32_t)r : 10;
}
static int8_t regex_match_tramp(const void *ctx, int32_t steps) {
    const IcuAuxCb *cb = (const IcuAuxCb*)ctx;
    if (!cb || !cb->guest_fn) return 0;
    uint64_t ga[2] = { cb->guest_ctx, (uint64_t)(uint32_t)steps };
    bool ok = false; uint64_t r = invoke_guest_cb(cb->guest_fn, 2, ga, &ok);
    return ok ? (int8_t)r : 0;
}
static int8_t regex_prog_tramp(const void *ctx, int64_t idx) {
    const IcuAuxCb *cb = (const IcuAuxCb*)ctx;
    if (!cb || !cb->guest_fn) return 0;
    uint64_t ga[2] = { cb->guest_ctx, (uint64_t)idx };
    bool ok = false; uint64_t r = invoke_guest_cb(cb->guest_fn, 2, ga, &ok);
    return ok ? (int8_t)r : 0;
}

typedef struct { uint64_t guest; uint64_t cbs[7]; int invalid; } IterBridge;
typedef struct {
    const void *context; int32_t length, start, index, limit, reserved, pad;
    int32_t (*getIndex)(void*, int32_t);
    int32_t (*move)(void*, int32_t, int32_t);
    int8_t (*hasNext)(void*);
    int8_t (*hasPrevious)(void*);
    int32_t (*current)(void*);
    int32_t (*next)(void*);
    int32_t (*previous)(void*);
    void *rfn; void *gs; void *ss;
} NativeUCharIter;

static int32_t it_call(void *p, int slot, uint32_t na, uint64_t x, uint64_t y) {
    IterBridge *b = (IterBridge*)(uintptr_t)((NativeUCharIter*)p)->context;
    uint64_t ga[3] = { b->guest, x, y };
    bool ok = false; uint64_t r = invoke_guest_cb(b->cbs[slot], na, ga, &ok);
    return ok ? (int32_t)r : -1;
}
static int32_t it_idx(void *p, int32_t o) { return it_call(p, 0, 2, (uint32_t)o, 0); }
static int32_t it_mov(void *p, int32_t d, int32_t o) { return it_call(p, 1, 3, (uint32_t)d, (uint32_t)o); }
static int8_t it_hn(void *p) { return (int8_t)it_call(p, 2, 1, 0, 0); }
static int8_t it_hp(void *p) { return (int8_t)it_call(p, 3, 1, 0, 0); }
static int32_t it_unit(void *p, int slot) {
    IterBridge *b = (IterBridge*)(uintptr_t)((NativeUCharIter*)p)->context;
    if (b->invalid) return -1;
    int32_t u = it_call(p, slot, 1, 0, 0);
    if (u < -1 || u > 0xFFFF) { b->invalid = 1; return -1; }
    return u;
}
static int32_t it_cur(void *p) { return it_unit(p, 4); }
static int32_t it_nxt(void *p) { return it_unit(p, 5); }
static int32_t it_prv(void *p) { return it_unit(p, 6); }
static NativeUCharIter it_make(const IterBridge *b) {
    NativeUCharIter n; memset(&n, 0, sizeof(n));
    n.context = b; n.getIndex = it_idx; n.move = it_mov; n.hasNext = it_hn; n.hasPrevious = it_hp;
    n.current = it_cur; n.next = it_nxt; n.previous = it_prv; return n;
}

typedef struct { uint64_t guest; uint64_t cbs[6]; } RepBridge;
static int32_t rep_len(const void *p) { const RepBridge *b = (const RepBridge*)p; uint64_t g[1]={b->guest}; return (int32_t)invoke_guest_cb(b->cbs[0],1,g,NULL); }
static uint16_t rep_ca(const void *p, int32_t i) { const RepBridge *b = (const RepBridge*)p; uint64_t g[2]={b->guest,(uint32_t)i}; return (uint16_t)invoke_guest_cb(b->cbs[1],2,g,NULL); }
static int32_t rep_c32(const void *p, int32_t i) { const RepBridge *b = (const RepBridge*)p; uint64_t g[2]={b->guest,(uint32_t)i}; return (int32_t)invoke_guest_cb(b->cbs[2],2,g,NULL); }
static void rep_repl(void *p, int32_t s, int32_t l, const uint16_t *t, int32_t n) { RepBridge *b = (RepBridge*)p; uint64_t g[5]={b->guest,(uint32_t)s,(uint32_t)l,(uint64_t)(uintptr_t)t,(uint32_t)n}; invoke_guest_cb(b->cbs[3],5,g,NULL); }
static void rep_ext(void *p, int32_t s, int32_t l, uint16_t *d) { RepBridge *b = (RepBridge*)p; uint64_t g[4]={b->guest,(uint32_t)s,(uint32_t)l,(uint64_t)(uintptr_t)d}; invoke_guest_cb(b->cbs[4],4,g,NULL); }
static void rep_cpy(void *p, int32_t s, int32_t l, int32_t d) { RepBridge *b = (RepBridge*)p; uint64_t g[4]={b->guest,(uint32_t)s,(uint32_t)l,(uint32_t)d}; invoke_guest_cb(b->cbs[5],4,g,NULL); }

typedef struct {
    uint16_t size; int8_t flush; void *converter;
    const void *source; const void *sourceLimit; void *target; const void *targetLimit; int32_t *offsets;
} CnvArgs;

static void cnv_tramp_common(const void *ctx, CnvArgs *args, const void *code, int32_t len, bool is_from, int32_t cp, int32_t reason, int32_t *status) {
    if (!ctx || !args || !status) return;
    IcuCnvCb cb = *(const IcuCnvCb*)ctx;
    uint64_t cnv_h = slab_find_raw(TAG_CNV, args->converter);
    CnvArgs local = *args;
    if (cnv_h) local.converter = (void*)(uintptr_t)cnv_h;
    CnvArgs orig = local;
    int32_t err = *status;
    uint64_t prev_c = g_active_cnv; int32_t prev_r = g_active_reason;
    g_active_cnv = cnv_h; g_active_reason = reason;
    bool ok = false;
    if (is_from) {
        uint64_t ga[7] = { cb.guest_ctx, (uint64_t)(uintptr_t)&local, (uint64_t)(uintptr_t)code, (uint32_t)len, (uint32_t)cp, (uint32_t)reason, (uint64_t)(uintptr_t)&err };
        invoke_guest_cb(cb.guest_fn, 7, ga, &ok);
    } else {
        uint64_t ga[6] = { cb.guest_ctx, (uint64_t)(uintptr_t)&local, (uint64_t)(uintptr_t)code, (uint32_t)len, (uint32_t)reason, (uint64_t)(uintptr_t)&err };
        invoke_guest_cb(cb.guest_fn, 6, ga, &ok);
    }
    g_active_cnv = prev_c; g_active_reason = prev_r;
    if (!ok) { *status = U_UNSUP_ERR; return; }
    size_t su = is_from ? 2 : 1, du = is_from ? 1 : 2;
    if (local.converter != orig.converter || local.sourceLimit != orig.sourceLimit || local.targetLimit != orig.targetLimit
        || (uintptr_t)local.source < (uintptr_t)orig.source || (uintptr_t)local.source > (uintptr_t)orig.sourceLimit
        || (uintptr_t)local.target < (uintptr_t)orig.target || (uintptr_t)local.target > (uintptr_t)orig.targetLimit
        || (((uintptr_t)local.source - (uintptr_t)orig.source) % su) != 0
        || (((uintptr_t)local.target - (uintptr_t)orig.target) % du) != 0
        || (!orig.offsets && local.offsets)
        || (orig.offsets && ((uintptr_t)local.offsets < (uintptr_t)orig.offsets || ((uintptr_t)local.offsets - (uintptr_t)orig.offsets) % 4 != 0))) {
        *status = U_ILLEGAL_ARG_ERR; return;
    }
    args->source = (const uint8_t*)args->source + ((uintptr_t)local.source - (uintptr_t)orig.source);
    args->target = (uint8_t*)args->target + ((uintptr_t)local.target - (uintptr_t)orig.target);
    if (args->offsets && orig.offsets) args->offsets = (int32_t*)((uint8_t*)args->offsets + ((uintptr_t)local.offsets - (uintptr_t)orig.offsets));
    *status = err;
}
static void cnv_from_tramp(const void *c, CnvArgs *a, const uint16_t *u, int32_t l, int32_t cp, int32_t r, int32_t *s) { cnv_tramp_common(c, a, u, l, true, cp, r, s); }
static void cnv_to_tramp(const void *c, CnvArgs *a, const char *u, int32_t l, int32_t r, int32_t *s) { cnv_tramp_common(c, a, u, l, false, 0, r, s); }

static int32_t dispatch_b(uint32_t subop, const uint64_t a[8], Rd *r, uint64_t *rep) {
    int32_t err = 0;
    if (subop == 200) { // b_call
        char sym[96], sig[64];
        if (!rd_cstr_buf(r, sym, sizeof(sym)) || !rd_cstr_buf(r, sig, sizeof(sig))) return ASPF_ICU_INVALID_ARG;
        uint64_t orig[13], ua[13], f0b = 0, f1b = 0;
        for (int i = 0; i < 13; i++) { if (!rd_u64(r, &orig[i])) return ASPF_ICU_INVALID_ARG; ua[i] = orig[i]; }
        if (!rd_u64(r, &f0b) || !rd_u64(r, &f1b)) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        if (strcmp(sym, "utext_close") == 0) {
            if (utext_untrack((uintptr_t)orig[0])) FN(void*(*)(void*), fn)((void*)(uintptr_t)orig[0]);
            return ASPF_ICU_OK;
        }
        uint16_t ctag = close_sym_tag(sym);
        if (ctag != TAG_NONE) { slab_close(orig[0], ctag); return ASPF_ICU_OK; }
        int sid = find_sig(sig); if (sid < 0) return ASPF_ICU_NOT_SUPPORTED;
        // Unwrap pointer slots in `sig`
        const char *sp = sig; int pi = 0;
        while (*sp && *sp != '-' && pi < 13) {
            if (*sp == 'p') ua[pi] = unwrap_p(orig[pi]);
            while (*sp && *sp != ',' && *sp != '-') sp++;
            if (*sp == ',') sp++;
            pi++;
        }
        // Temporarily unwrap `args->converter` inside `ucnv_cb*Write*` (`ua[0]`)
        // and `UCNV_{FROM,TO}_U_CALLBACK_*` (`ua[1]`).
        bool swapped_cb = false; uint64_t saved_cb_cnv = 0; CnvArgs *cb_args = NULL;
        uint64_t cb_args_u = 0;
        if (strncmp(sym, "ucnv_cb", 7) == 0) cb_args_u = ua[0];
        else if (strncmp(sym, "UCNV_FROM_U_CALLBACK_", 21) == 0
                 || strncmp(sym, "UCNV_TO_U_CALLBACK_", 19) == 0) cb_args_u = ua[1];
        if (cb_args_u) {
            cb_args = (CnvArgs*)(uintptr_t)cb_args_u;
            uint64_t cur_c = (uint64_t)(uintptr_t)cb_args->converter;
            if (is_slab_bits(cur_c)) {
                void *rc = slab_get(cur_c, NULL, NULL);
                if (rc) { saved_cb_cnv = cur_c; cb_args->converter = rc; swapped_cb = true; }
            }
        }
        uint64_t ru = 0, rf = 0;
        invoke_sig(sid, fn, ua, bits_f64(f0b), bits_f64(f1b), &ru, &rf);
        if (swapped_cb) cb_args->converter = (void*)(uintptr_t)saved_cb_cnv;
        // Ownership adoptions on success
        if (strcmp(sym, "udat_adoptNumberFormat") == 0) slab_set_owned(orig[1], 0);
        else if (strcmp(sym, "udat_adoptNumberFormatForFields") == 0 && ua[3] && *(int32_t*)(uintptr_t)ua[3] <= 0) slab_set_owned(orig[2], 0);
        else if (strcmp(sym, "ucasemap_setBreakIterator") == 0 && ua[2] && *(int32_t*)(uintptr_t)ua[2] <= 0) slab_set_owned(orig[1], 0);
        // Wrap `->p` opaque returns
        size_t sl = strlen(sig);
        if (sl >= 2 && sig[sl - 1] == 'p' && ru != 0) {
            int di = -1;
            if (is_utext_open(sym, &di)) {
                if (di < 0 || ua[di] == 0 || ru != ua[di]) utext_track((uintptr_t)ru);
            } else if ((strcmp(sym, "unum_parseToUFormattable") == 0 && orig[1] && ru == ua[1])) {
                ru = orig[1];
            } else if ((strcmp(sym, "ures_getByIndex") == 0 || strcmp(sym, "ures_getByKey") == 0) && orig[2] && ru == ua[2]) {
                ru = orig[2];
            } else {
                uint16_t rt = TAG_NONE; int rk = b_ret_kind(sym, &rt);
                if (rk == 1) ru = slab_alloc(rt, (void*)(uintptr_t)ru, 1, NULL, NULL, NULL);
                else if (rk == 2) ru = slab_intern_borrowed(rt, (void*)(uintptr_t)ru);
            }
        }
        rep[0] = ru; rep[1] = rf; return ASPF_ICU_OK;
    }
    switch (subop) {
    case 201: { // bidi_set_class_callback
        void *fn = icu_sym("ubidi_setClassCallback"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        IcuAuxCb *nc = NULL;
        if (a[2]) { nc = (IcuAuxCb*)malloc(sizeof(*nc)); if (!nc) return ASPF_ICU_UNAVAILABLE; nc->owner_id = a[1]; nc->guest_fn = a[2]; nc->guest_ctx = a[3]; }
        err = (int32_t)a[4];
        FN(void(*)(void*,void*,const void*,void*,const void**,int32_t*), fn)(h, nc ? (void*)(uintptr_t)bidi_class_tramp : NULL, nc, NULL, NULL, &err);
        if (err <= 0) {
            uint64_t sh = slab_resolve_h(a[0]);
            pthread_mutex_lock(&g_slab_mu);
            SlabSlot *s = &g_slab[slab_idx(sh)]; void *old = NULL;
            if (s->live && s->gen == slab_gen(sh)) { old = s->cb1; s->cb1 = nc; nc = NULL; }
            pthread_mutex_unlock(&g_slab_mu);
            free(old);
        }
        free(nc); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 202: case 203: { // regex_set_{match,progress}_callback
        void *fn = icu_sym(subop == 202 ? "uregex_setMatchCallback" : "uregex_setFindProgressCallback");
        if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        IcuAuxCb *nc = NULL;
        if (a[1]) { nc = (IcuAuxCb*)malloc(sizeof(*nc)); if (!nc) return ASPF_ICU_UNAVAILABLE; nc->owner_id = 0; nc->guest_fn = a[1]; nc->guest_ctx = a[2]; }
        err = (int32_t)a[3];
        void *tr = (subop == 202) ? (void*)(uintptr_t)regex_match_tramp : (void*)(uintptr_t)regex_prog_tramp;
        FN(void(*)(void*,void*,const void*,int32_t*), fn)(h, nc ? tr : NULL, nc, &err);
        if (err <= 0) {
            uint64_t sh = slab_resolve_h(a[0]);
            pthread_mutex_lock(&g_slab_mu);
            SlabSlot *s = &g_slab[slab_idx(sh)]; void *old = NULL;
            if (s->live && s->gen == slab_gen(sh)) {
                if (subop == 202) { old = s->cb1; s->cb1 = nc; } else { old = s->cb2; s->cb2 = nc; }
                nc = NULL;
            }
            pthread_mutex_unlock(&g_slab_mu);
            free(old);
        }
        free(nc); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 204: { // ucol_strcoll_iter
        void *fn = icu_sym("ucol_strcollIter"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        IterBridge sb = { a[1], {0}, 0 }, db = { a[2], {0}, 0 };
        for (int i = 0; i < 7; i++) if (!rd_u64(r, &sb.cbs[i])) return ASPF_ICU_INVALID_ARG;
        for (int i = 0; i < 7; i++) if (!rd_u64(r, &db.cbs[i])) return ASPF_ICU_INVALID_ARG;
        NativeUCharIter ns = it_make(&sb), nd = it_make(&db);
        err = (int32_t)a[3];
        int32_t v = FN(int32_t(*)(const void*,void*,void*,int32_t*), fn)(h, &ns, &nd, &err);
        if ((sb.invalid || db.invalid) && err <= 0) err = U_INVALID_CHAR_ERR;
        rep[0] = (uint32_t)v; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 205: { // ucol_next_sort_key_part
        void *fn = icu_sym("ucol_nextSortKeyPart"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        IterBridge sb = { a[1], {0}, 0 };
        for (int i = 0; i < 7; i++) if (!rd_u64(r, &sb.cbs[i])) return ASPF_ICU_INVALID_ARG;
        NativeUCharIter ns = it_make(&sb);
        err = (int32_t)a[5];
        int32_t v = FN(int32_t(*)(const void*,void*,uint32_t*,uint8_t*,int32_t,int32_t*), fn)(
            h, &ns, (uint32_t*)(uintptr_t)a[2], (uint8_t*)(uintptr_t)a[3], (int32_t)a[4], &err);
        if (sb.invalid && err <= 0) err = U_INVALID_CHAR_ERR;
        rep[0] = (uint32_t)v; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 206: { // utrans_trans_replaceable
        void *fn = icu_sym(a[0] ? "utrans_transIncremental" : "utrans_trans");
        if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[1], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        RepBridge rb = { a[2], {0} };
        for (int i = 0; i < 6; i++) if (!rd_u64(r, &rb.cbs[i])) return ASPF_ICU_INVALID_ARG;
        static const struct {
            int32_t (*l)(const void*); uint16_t (*ca)(const void*,int32_t); int32_t (*c32)(const void*,int32_t);
            void (*rp)(void*,int32_t,int32_t,const uint16_t*,int32_t); void (*ex)(void*,int32_t,int32_t,uint16_t*); void (*cp)(void*,int32_t,int32_t,int32_t);
        } vt = { rep_len, rep_ca, rep_c32, rep_repl, rep_ext, rep_cpy };
        err = (int32_t)a[5];
        FN(void(*)(const void*,void*,const void*,int32_t,void*,int32_t*), fn)(h, &rb, &vt, (int32_t)a[3], (void*)(uintptr_t)a[4], &err);
        rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 207: { // ucnv_get_callback
        bool is_from = a[0] != 0;
        void *fg = icu_sym(is_from ? "ucnv_getFromUCallBack" : "ucnv_getToUCallBack");
        void *fd = icu_sym(is_from ? "UCNV_FROM_U_CALLBACK_SUBSTITUTE" : "UCNV_TO_U_CALLBACK_SUBSTITUTE");
        if (!fg || !fd) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[1], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        void *act = NULL; const void *ctx = NULL;
        FN(void(*)(const void*,void**,const void**), fg)(h, &act, &ctx);
        void *tr = is_from ? (void*)(uintptr_t)cnv_from_tramp : (void*)(uintptr_t)cnv_to_tramp;
        if (act == tr && ctx) {
            const IcuCnvCb *cb = (const IcuCnvCb*)ctx;
            rep[0] = 1; rep[1] = cb->guest_fn; rep[2] = cb->guest_ctx;
        } else if (act == fd) {
            rep[0] = 2; rep[1] = 0; rep[2] = (uint64_t)(uintptr_t)ctx;
        } else { rep[0] = 0; }
        return ASPF_ICU_OK;
    }
    case 208: { // ucnv_set_callback
        bool is_from = a[0] != 0;
        void *fs = icu_sym(is_from ? "ucnv_setFromUCallBack" : "ucnv_setToUCallBack");
        if (!fs) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[1], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        IcuCnvCb *nc = (IcuCnvCb*)malloc(sizeof(*nc)); if (!nc) return ASPF_ICU_UNAVAILABLE;
        nc->refs = 1; nc->guest_fn = a[2]; nc->guest_ctx = a[3];
        void *tr = is_from ? (void*)(uintptr_t)cnv_from_tramp : (void*)(uintptr_t)cnv_to_tramp;
        err = (int32_t)a[4];
        FN(void(*)(void*,void*,const void*,void*,const void**,int32_t*), fs)(h, tr, nc, NULL, NULL, &err);
        if (err <= 0) {
            uint64_t sh = slab_resolve_h(a[1]); IcuCnvCb *old = NULL;
            pthread_mutex_lock(&g_slab_mu);
            SlabSlot *s = &g_slab[slab_idx(sh)];
            if (s->live && s->gen == slab_gen(sh)) {
                if (is_from) { old = (IcuCnvCb*)s->cb1; s->cb1 = nc; } else { old = (IcuCnvCb*)s->cb2; s->cb2 = nc; }
                nc = NULL;
            }
            pthread_mutex_unlock(&g_slab_mu);
            cnv_cb_unref(old);
        }
        cnv_cb_unref(nc); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 209: case 210: { // ucnv_clone_scoped, ucnv_set_subst_string_scoped
        void *ft = icu_sym("ucnv_getType"); if (!ft) return ASPF_ICU_NOT_SUPPORTED;
        uint64_t ch = (subop == 209) ? a[1] : a[0];
        void *h = slab_get(ch, NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        if (FN(int32_t(*)(const void*), ft)(h) == UCNV_COMPOUND_TEXT) { rep[5] = U_UNSUP_ERR; return ASPF_ICU_OK; }
        if (subop == 210) {
            void *fs = icu_sym("ucnv_setSubstString"); if (!fs) return ASPF_ICU_NOT_SUPPORTED;
            err = (int32_t)a[3];
            FN(void(*)(void*,const uint16_t*,int32_t,int32_t*), fs)(h, (const uint16_t*)(uintptr_t)a[1], (int32_t)a[2], &err);
            rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        }
        bool is_safe = a[0] != 0;
        void *fc = is_safe ? icu_sym("ucnv_safeClone") : icu_sym("ucnv_clone");
        if (!fc) { is_safe = true; fc = icu_sym("ucnv_safeClone"); if (!fc) return ASPF_ICU_NOT_SUPPORTED; }
        err = (int32_t)a[3];
        void *raw = is_safe ? FN(void*(*)(const void*,void*,int32_t*,int32_t*), fc)(h, NULL, (int32_t*)(uintptr_t)a[2], &err)
                            : FN(void*(*)(const void*,int32_t*), fc)(h, &err);
        uint64_t nh = 0;
        if (raw && err <= 0) {
            nh = slab_alloc(TAG_CNV, raw, 1, NULL, NULL, NULL);
            uint64_t sh = slab_resolve_h(ch);
            if (nh && sh) {
                pthread_mutex_lock(&g_slab_mu);
                SlabSlot *src = &g_slab[slab_idx(sh)], *dst = &g_slab[slab_idx(nh)];
                if (src->live && src->gen == slab_gen(sh) && dst->live) {
                    IcuCnvCb *c1 = (IcuCnvCb*)src->cb1, *c2 = (IcuCnvCb*)src->cb2;
                    if (c1) c1->refs++;
                    if (c2) c2->refs++;
                    dst->cb1 = c1; dst->cb2 = c2;
                }
                pthread_mutex_unlock(&g_slab_mu);
            }
        }
        if (!nh && raw) { void *fcl = icu_sym("ucnv_close"); if (fcl) FN(void(*)(void*), fcl)(raw); }
        rep[0] = nh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 211: rep[0] = g_active_cnv; rep[1] = (uint32_t)g_active_reason; return ASPF_ICU_OK;
    default: return ASPF_ICU_NOT_FOUND;
    }
}

// ---- Subop 213: MLang console line breaking (W25-1E; leaves 212 untouched) ----

static bool icu_console_space(uint16_t u) {
    return u == 0x0009u || u == 0x0020u || u == 0x1680u
        || (u >= 0x2000u && u <= 0x2006u)
        || (u >= 0x2008u && u <= 0x200Bu)
        || u == 0x205Fu || u == 0x3000u;
}

static bool icu_console_hard_break(uint16_t u) {
    return (u >= 0x000Au && u <= 0x000Du) || u == 0x0085u || u == 0x2028u || u == 0x2029u;
}

static uint64_t icu_console_width(
    const uint16_t *cluster,
    size_t len,
    int8_t (*f_char_type)(int32_t),
    int32_t (*f_int_prop)(int32_t, int32_t),
    int8_t (*f_bin_prop)(int32_t, int32_t)
) {
    if (len == 1u && cluster[0] <= 0x007Fu) {
        return 1u;
    }
    bool emoji_style = false;
    for (size_t i = 0; i < len; i++) {
        if (cluster[i] == 0xFE0Fu) { emoji_style = true; break; }
    }
    uint64_t width = 0u;
    for (size_t i = 0; i < len; ) {
        uint32_t cp = 0xFFFDu;
        uint16_t u0 = cluster[i++];
        if (u0 >= 0xD800u && u0 <= 0xDBFFu) {
            if (i < len && cluster[i] >= 0xDC00u && cluster[i] <= 0xDFFFu) {
                uint16_t u1 = cluster[i++];
                cp = 0x10000u + (((uint32_t)(u0 - 0xD800u)) << 10) + (uint32_t)(u1 - 0xDC00u);
            }
        } else if (u0 < 0xDC00u || u0 > 0xDFFFu) {
            cp = u0;
        }
        int32_t cpi = (int32_t)cp;
        int8_t ct = f_char_type(cpi);
        if (ct == 6 || ct == 7 || ct == 16) {
            continue;
        }
        int32_t eaw = f_int_prop(cpi, 0x1004);
        if (eaw == 3 || eaw == 5 || f_bin_prop(cpi, 58) != 0 || (emoji_style && f_bin_prop(cpi, 57) != 0)) {
            return 2u;
        }
        width = 1u;
    }
    return width;
}

static int32_t icu_break_console_line(uint64_t columns, Rd *r, uint64_t *rep) {
    const uint8_t *loc_p = NULL;
    uint32_t loc_len = 0u;
    uint32_t text_len = 0u;
    if (!rd_bytes(r, &loc_p, &loc_len) || loc_len > 128u) return ASPF_ICU_INVALID_ARG;
    for (uint32_t i = 0; i < loc_len; i++) {
        if (loc_p[i] == 0u) return ASPF_ICU_INVALID_ARG;
    }
    if (!rd_u32(r, &text_len) || text_len > 131072u) return ASPF_ICU_INVALID_ARG;
    size_t text_bytes = (size_t)text_len * 2u;
    if (text_bytes > r->len - r->off) return ASPF_ICU_INVALID_ARG;
    const uint8_t *text_p = r->p + r->off;

    void *s_ct = icu_sym("u_charType");
    void *s_ip = icu_sym("u_getIntPropertyValue");
    void *s_bp = icu_sym("u_hasBinaryProperty");
    void *s_open = icu_sym("ubrk_open");
    void *s_next = icu_sym("ubrk_next");
    void *s_close = icu_sym("ubrk_close");
    void *s_isb = icu_sym("ubrk_isBoundary");
    void *s_prec = icu_sym("ubrk_preceding");
    if (!s_ct || !s_ip || !s_bp || !s_open || !s_next || !s_close || !s_isb || !s_prec) {
        return ASPF_ICU_NOT_SUPPORTED;
    }
    int8_t (*f_ct)(int32_t) = FN(int8_t(*)(int32_t), s_ct);
    int32_t (*f_ip)(int32_t, int32_t) = FN(int32_t(*)(int32_t, int32_t), s_ip);
    int8_t (*f_bp)(int32_t, int32_t) = FN(int8_t(*)(int32_t, int32_t), s_bp);
    void *(*f_open)(int32_t, const char*, const uint16_t*, int32_t, int32_t*) =
        FN(void*(*)(int32_t, const char*, const uint16_t*, int32_t, int32_t*), s_open);
    int32_t (*f_next)(void*) = FN(int32_t(*)(void*), s_next);
    void (*f_close)(void*) = FN(void(*)(void*), s_close);
    int8_t (*f_isb)(void*, int32_t) = FN(int8_t(*)(void*, int32_t), s_isb);
    int32_t (*f_prec)(void*, int32_t) = FN(int32_t(*)(void*, int32_t), s_prec);

    if (text_len == 0u) {
        rep[0] = 0u; rep[1] = 0u; rep[2] = 1u;
        return ASPF_ICU_OK;
    }
    uint16_t stack_u[256];
    uint16_t *units = text_len <= 256u ? stack_u : (uint16_t*)malloc(text_bytes);
    if (!units) return ASPF_ICU_UNAVAILABLE;
    memcpy(units, text_p, text_bytes);

    size_t hard = (size_t)text_len;
    for (size_t i = 0; i < (size_t)text_len; i++) {
        if (icu_console_hard_break(units[i])) { hard = i; break; }
    }
    size_t after = hard;
    if (hard < (size_t)text_len) {
        after = (units[hard] == 13u && hard + 1u < (size_t)text_len && units[hard + 1u] == 10u)
            ? hard + 2u : hard + 1u;
    }
    if (hard == 0u) {
        if (units != stack_u) free(units);
        rep[0] = 0u; rep[1] = (uint64_t)after; rep[2] = 1u;
        return ASPF_ICU_OK;
    }

    char loc[129];
    if (loc_len > 0u) memcpy(loc, loc_p, loc_len);
    loc[loc_len] = '\0';

    int32_t err = U_ZERO_ERR;
    void *graphemes = f_open(0, loc, units, (int32_t)hard, &err);
    if (!graphemes || err > 0) {
        if (graphemes) f_close(graphemes);
        if (units != stack_u) free(units);
        rep[2] = 0u; rep[5] = (uint32_t)err;
        return ASPF_ICU_OK;
    }
    size_t limit = 0u;
    uint64_t width = 0u;
    bool failed = false;
    while (limit < hard) {
        int32_t nxt = f_next(graphemes);
        if (nxt <= (int32_t)limit || (size_t)nxt > hard) { failed = true; break; }
        width += icu_console_width(units + limit, (size_t)nxt - limit, f_ct, f_ip, f_bp);
        if (width > columns) break;
        limit = (size_t)nxt;
    }
    f_close(graphemes);
    if (failed) {
        if (units != stack_u) free(units);
        rep[2] = 0u;
        return ASPF_ICU_OK;
    }
    if (limit == hard) {
        if (units != stack_u) free(units);
        rep[0] = (uint64_t)hard; rep[1] = (uint64_t)after; rep[2] = 1u;
        return ASPF_ICU_OK;
    }
    if (limit == 0u && !icu_console_space(units[0])) {
        if (units != stack_u) free(units);
        rep[2] = 0u;
        return ASPF_ICU_OK;
    }
    size_t line = limit;
    if (limit > 0u && !icu_console_space(units[limit]) && !icu_console_space(units[limit - 1u])) {
        err = U_ZERO_ERR;
        void *lines = f_open(2, loc, units, (int32_t)hard, &err);
        if (!lines || err > 0) {
            if (lines) f_close(lines);
            if (units != stack_u) free(units);
            rep[2] = 0u; rep[5] = (uint32_t)err;
            return ASPF_ICU_OK;
        }
        if (f_isb(lines, (int32_t)limit) == 0) {
            int32_t boundary = f_prec(lines, (int32_t)limit);
            if (boundary > 0 && (size_t)boundary <= limit) {
                line = (size_t)boundary;
            }
        }
        f_close(lines);
    }
    while (line > 0u && icu_console_space(units[line - 1u])) {
        line--;
    }
    size_t next_pos = line;
    while (next_pos < hard && icu_console_space(units[next_pos])) {
        next_pos++;
    }
    if (units != stack_u) free(units);
    rep[0] = (uint64_t)line;
    rep[1] = (uint64_t)(next_pos == hard ? after : next_pos);
    rep[2] = 1u;
    return ASPF_ICU_OK;
}

// ---- `0x1801:212` (`ubrk_clone` / `ubrk_safeClone` for `W25-2D`) ----

static int32_t icu_break_clone(uint64_t h, uint64_t *rep) {
    if (h == 0u) return ASPF_ICU_INVALID_ARG;
    uint16_t tag = TAG_NONE;
    void *bi = slab_get(h, &tag, NULL);
    if (!bi || tag != TAG_BRK) return ASPF_ICU_INVALID_ARG;
    void *f_clone = icu_sym("ubrk_clone");
    void *f_safe = f_clone ? NULL : icu_sym("ubrk_safeClone");
    if (!f_clone && !f_safe) return ASPF_ICU_NOT_SUPPORTED;
    int32_t err = U_ZERO_ERR;
    void *cloned = f_clone
        ? FN(void *(*)(const void *, int32_t *), f_clone)(bi, &err)
        : FN(void *(*)(const void *, void *, int32_t *, int32_t *), f_safe)(bi, NULL, NULL, &err);
    rep[5] = (uint32_t)err;
    if (!cloned || err > 0) {
        if (cloned) {
            void *fc = icu_sym("ubrk_close");
            if (fc) FN(void (*)(void *), fc)(cloned);
        }
        return ASPF_ICU_OK;
    }
    uint64_t nh = slab_alloc(TAG_BRK, cloned, 1, NULL, NULL, NULL);
    if (nh == 0u) {
        void *fc = icu_sym("ubrk_close");
        if (fc) FN(void (*)(void *), fc)(cloned);
        return ASPF_ICU_UNAVAILABLE;
    }
    rep[0] = nh;
    return ASPF_ICU_OK;
}

// ---- Top-level entry ----

int32_t aspf_runner_icu_dispatch(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (!rep_u64) return ASPF_ICU_INVALID_ARG;
    for (int i = 0; i < 6; i++) rep_u64[i] = 0;
    const uint64_t a[8] = { a0, a1, a2, a3, a4, a5, a6, a7 };
    Rd r = { in_buf, in_buf ? in_len : 0, 0 };
    if (subop >= 10 && subop <= 89) return dispatch_core(subop, a, &r, out_buf, out_cap, rep_u64);
    if (subop >= 90 && subop <= 169) return dispatch_core_h(subop, a, &r, out_buf, out_cap, rep_u64);
    if (subop >= 200 && subop <= 211) return dispatch_b(subop, a, &r, rep_u64);
    switch (subop) {
    case 0: { // has_symbol
        char sym[96];
        if (!in_buf || in_len == 0 || in_len >= sizeof(sym)) return ASPF_ICU_INVALID_ARG;
        memcpy(sym, in_buf, in_len); sym[in_len] = '\0';
        rep_u64[0] = icu_sym(sym) ? 1 : 0; return ASPF_ICU_OK;
    }
    case 1: slab_close(a1, (uint16_t)a0); return ASPF_ICU_OK;
    case 2: { // take_spill
        if (!g_spill_buf || a0 != g_spill_seq) return ASPF_ICU_NOT_FOUND;
        rep_u64[4] = g_spill_len;
        if (!out_buf || out_cap < g_spill_len) return ASPF_ICU_BUFFER_TOO_SMALL;
        memcpy(out_buf, g_spill_buf, g_spill_len);
        rep_u64[0] = g_spill_rep[0]; rep_u64[1] = g_spill_rep[1]; rep_u64[2] = g_spill_rep[2]; rep_u64[5] = g_spill_rep[3];
        free(g_spill_buf); g_spill_buf = NULL; g_spill_len = 0; return ASPF_ICU_OK;
    }
    case 3: alias_set(a0, a1); return ASPF_ICU_OK;
    case 4: { // slab_probe
        uint16_t t = 0; uint8_t ow = 0;
        void *p = slab_get(a0, &t, &ow);
        rep_u64[0] = p ? 1 : 0; rep_u64[1] = t; rep_u64[2] = ow; return ASPF_ICU_OK;
    }
    case 5: { // uset_from_bounds
        int32_t berr = 0; void *set = uset_build(&r, &berr);
        if (!set) return berr == U_UNSUP_ERR ? ASPF_ICU_NOT_SUPPORTED : ASPF_ICU_INVALID_ARG;
        uint64_t sh = slab_alloc(TAG_SET, set, 1, NULL, NULL, NULL);
        if (!sh) { void *fc = icu_sym("uset_close"); if (fc) FN(void(*)(void*), fc)(set); return ASPF_ICU_UNAVAILABLE; }
        rep_u64[0] = sh; return ASPF_ICU_OK;
    }
    case 6: { // uset_dump
        void *set = slab_get(a0, NULL, NULL); if (!set) return ASPF_ICU_INVALID_ARG;
        Wr w = {0}; int32_t e = 0; int32_t rc = uset_dump(set, &w, &e);
        if (rc != ASPF_ICU_OK) { free(w.p); return rc; }
        rep_u64[5] = (uint32_t)e; return reply_wr(&w, out_buf, out_cap, rep_u64);
    }
    case 7: { // msg_to_pattern
        void *fn = icu_sym("umsg_toPattern"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a0, NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        int32_t e = (int32_t)a1;
        int32_t need = FN(int32_t(*)(const void*,uint16_t*,int32_t,int32_t*), fn)(h, NULL, 0, &e);
        if (need <= 0 || (e > 0 && e != U_BUF_OVERFLOW_ERR)) { rep_u64[0] = (uint32_t)need; rep_u64[5] = (uint32_t)e; return ASPF_ICU_OK; }
        uint16_t *buf = (uint16_t*)malloc(((size_t)need + 1) * 2); if (!buf) return ASPF_ICU_UNAVAILABLE;
        e = (int32_t)a1; int32_t got = FN(int32_t(*)(const void*,uint16_t*,int32_t,int32_t*), fn)(h, buf, need + 1, &e);
        rep_u64[0] = (uint32_t)got; rep_u64[5] = (uint32_t)e;
        int32_t rc = reply_bytes(buf, (got > 0 && e <= 0) ? (size_t)got * 2 : 0, out_buf, out_cap, rep_u64);
        free(buf); return rc;
    }
    case 8: slab_set_owned(a0, (uint8_t)(a1 != 0)); return ASPF_ICU_OK;
    case 212: return icu_break_clone(a0, rep_u64);
    case 213: return icu_break_console_line(a0, &r, rep_u64);
    default: return ASPF_ICU_NOT_FOUND;
    }
}
#endif
