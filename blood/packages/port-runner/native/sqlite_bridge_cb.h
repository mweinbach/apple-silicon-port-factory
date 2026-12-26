// SPDX-License-Identifier: MIT OR Apache-2.0
// Internal callback, hook, R*Tree, virtual-table, and VFS trampoline fragment
// included solely from `sqlite_bridge.c` (keeps every native file <= 1,500 LOC).
#ifndef ASPF_SQLITE_BRIDGE_INTERNAL
#error "sqlite_bridge_cb.h is private to sqlite_bridge.c"
#endif

// ---- Pending native->Blood event queue (drained via subop 4 POLL_EVENTS) ----
// Wire record per event: 32 bytes (4 x uint64_t):
//   tag: 1 = VFS file projection (native_file, guest_file, 0)
//        2 = VFS journal bind/open/unbind (name_va, main_guest, open_guest | (op << 56))
//        3 = token destroyed (kind: 2=func,3=coll,4=ptr,5=av,6=cd,7=vtab,8=rtree; tok; unsynced)
//        4 = VFS bridge destroyed (bridge_id, 0, 0)
enum {
    SQ_EVT_CAP = 4096,
    SQ_META_HOOK = 1,
    SQ_META_FUNC = 2,
    SQ_META_COLL = 3,
    SQ_META_PTR = 4,
    SQ_META_AV = 5,
    SQ_META_CD = 6,
    SQ_META_VTAB = 7,
    SQ_META_RTREE = 8,
    SQ_META_VFS_ENTRY = 9,
    SQ_META_CAP = 4096,
    SQ_VFS_ENT_CAP = 512,
    SQ_SHADOW_MAX = 32
};

typedef struct { uint64_t tag, a, b, c; } SqEvent;
static SqEvent g_evts[SQ_EVT_CAP];
static uint32_t g_evt_head = 0, g_evt_count = 0;

static void evt_push_locked(uint64_t tag, uint64_t a, uint64_t b, uint64_t c) {
    if (g_evt_count >= SQ_EVT_CAP) {
        g_evt_head = (g_evt_head + 1u) % SQ_EVT_CAP;
        g_evt_count--;
    }
    uint32_t pos = (g_evt_head + g_evt_count) % SQ_EVT_CAP;
    g_evts[pos].tag = tag; g_evts[pos].a = a; g_evts[pos].b = b; g_evts[pos].c = c;
    g_evt_count++;
}

static void evt_push(uint64_t tag, uint64_t a, uint64_t b, uint64_t c) {
    pthread_mutex_lock(&g_slab_mu);
    evt_push_locked(tag, a, b, c);
    pthread_mutex_unlock(&g_slab_mu);
}

static int32_t handle_poll_events(uint8_t *ob, uint32_t oc, uint64_t *rep) {
    pthread_mutex_lock(&g_slab_mu);
    uint32_t max_take = oc / 32u;
    if (max_take == 0) {
        rep[0] = g_evt_count;
        pthread_mutex_unlock(&g_slab_mu);
        return ASPF_SQ_OK;
    }
    uint32_t take = g_evt_count < max_take ? g_evt_count : max_take;
    for (uint32_t i = 0; i < take; i++) {
        SqEvent *e = &g_evts[(g_evt_head + i) % SQ_EVT_CAP];
        uint8_t *dst = ob + (size_t)i * 32u;
        memcpy(dst, &e->tag, 8);
        memcpy(dst + 8, &e->a, 8);
        memcpy(dst + 16, &e->b, 8);
        memcpy(dst + 24, &e->c, 8);
    }
    g_evt_head = (g_evt_head + take) % SQ_EVT_CAP;
    g_evt_count -= take;
    rep[0] = take;
    rep[1] = g_evt_count;
    rep[4] = take * 32u;
    pthread_mutex_unlock(&g_slab_mu);
    return ASPF_SQ_OK;
}

// ---- Synced callback metadata tables (protected by g_slab_mu) ----

typedef struct {
    uint64_t key; // token or ((db_idx << 8) | hook_kind)
    uint64_t db_h;
    uint64_t fn[7];
    uint64_t arg;
    uint64_t extra;
    uint64_t methods[24];
    int32_t aux_i32;
    uint8_t kind;
    uint8_t synced;
    uint8_t live;
} SqMeta;

typedef struct {
    uint64_t entry_id;
    uint64_t guest_va;
    uint64_t app_data;
    int32_t file_size;
    int32_t max_path;
    uint64_t methods[16];
    uint8_t live;
} SqVfsEnt;

typedef struct {
    uint64_t db_h;
    uint64_t method;
    uint8_t live;
} SqShadow;

static SqMeta g_meta[SQ_META_CAP];
static SqVfsEnt g_vfs_ents[SQ_VFS_ENT_CAP];
static SqShadow g_shadows[SQ_SHADOW_MAX];

static SqMeta *meta_find_locked(uint8_t kind, uint64_t key, bool create) {
    if (key == 0) return NULL;
    SqMeta *free_sl = NULL;
    uint32_t mask = SQ_META_CAP - 1u;
    uint32_t idx = (uint32_t)((key ^ (key >> 17) ^ ((uint64_t)kind * 2654435761u)) & mask);
    for (uint32_t i = 0; i < SQ_META_CAP; i++) {
        SqMeta *m = &g_meta[(idx + i) & mask];
        if (m->live) {
            if (m->kind == kind && m->key == key) return m;
        } else if (!free_sl) {
            free_sl = m;
        }
    }
    if (create && free_sl) {
        memset(free_sl, 0, sizeof(*free_sl));
        free_sl->kind = kind;
        free_sl->key = key;
        free_sl->live = 1;
        return free_sl;
    }
    return NULL;
}

static bool meta_take_copy(uint8_t kind, uint64_t key, SqMeta *out, bool erase) {
    pthread_mutex_lock(&g_slab_mu);
    SqMeta *m = meta_find_locked(kind, key, false);
    if (!m) { pthread_mutex_unlock(&g_slab_mu); return false; }
    if (out) *out = *m;
    bool was_synced = m->synced != 0;
    if (erase) m->live = 0;
    pthread_mutex_unlock(&g_slab_mu);
    return was_synced;
}

static SqVfsEnt *vfs_ent_find_locked(uint64_t entry_id, bool create) {
    if (entry_id == 0) return NULL;
    SqVfsEnt *free_sl = NULL;
    for (uint32_t i = 0; i < SQ_VFS_ENT_CAP; i++) {
        if (g_vfs_ents[i].live) {
            if (g_vfs_ents[i].entry_id == entry_id) return &g_vfs_ents[i];
        } else if (!free_sl) {
            free_sl = &g_vfs_ents[i];
        }
    }
    if (create && free_sl) {
        memset(free_sl, 0, sizeof(*free_sl));
        free_sl->entry_id = entry_id;
        free_sl->live = 1;
        return free_sl;
    }
    return NULL;
}

static int32_t handle_sync_meta(const uint64_t a[8], const uint8_t *ib, uint32_t il) {
    uint8_t kind = (uint8_t)a[0];
    uint64_t key = a[1];
    if (kind == SQ_META_VFS_ENTRY) {
        if (il < 16u * 8u) return ASPF_SQ_INVALID_ARG;
        pthread_mutex_lock(&g_slab_mu);
        SqVfsEnt *ve = vfs_ent_find_locked(key, true);
        if (!ve) { pthread_mutex_unlock(&g_slab_mu); return ASPF_SQ_UNAVAILABLE; }
        ve->guest_va = a[2];
        ve->app_data = a[3];
        ve->file_size = (int32_t)a[4];
        ve->max_path = (int32_t)a[5];
        for (int i = 0; i < 16; i++) ve->methods[i] = rd_u64_at(ib + (size_t)i * 8u);
        pthread_mutex_unlock(&g_slab_mu);
        return ASPF_SQ_OK;
    }
    pthread_mutex_lock(&g_slab_mu);
    uint64_t mkey = (kind == SQ_META_HOOK) ? ((a[2] << 4) ^ ((a[1] & 0xFFFFFFFFu) + 1u)) : key;
    SqMeta *m = meta_find_locked(kind, mkey, true);
    if (!m) { pthread_mutex_unlock(&g_slab_mu); return ASPF_SQ_UNAVAILABLE; }
    m->db_h = a[2];
    m->synced = 1;
    if (kind == SQ_META_HOOK) {
        m->fn[0] = a[3]; // guest_fn
        m->arg = a[4];   // guest_arg
    } else if (kind == SQ_META_FUNC) {
        if (il < 56u) { pthread_mutex_unlock(&g_slab_mu); return ASPF_SQ_INVALID_ARG; }
        for (int i = 0; i < 6; i++) m->fn[i] = rd_u64_at(ib + (size_t)i * 8u);
        m->arg = rd_u64_at(ib + 48u);
    } else if (kind == SQ_META_COLL || kind == SQ_META_AV || kind == SQ_META_RTREE) {
        m->fn[0] = a[3]; // compare / callback
        m->fn[1] = a[4]; // destroy
        m->arg = a[5];   // arg / context
        m->aux_i32 = (int32_t)a[6]; // is_geometry for rtree
    } else if (kind == SQ_META_PTR || kind == SQ_META_CD) {
        m->arg = a[3];   // ptr / value
        m->fn[0] = a[4]; // destroy
    } else if (kind == SQ_META_VTAB) {
        if (il < 24u * 8u) { pthread_mutex_unlock(&g_slab_mu); return ASPF_SQ_INVALID_ARG; }
        m->extra = a[3]; // original_va
        m->arg = a[4];   // aux
        m->fn[0] = a[5]; // destructor
        m->aux_i32 = (int32_t)a[6]; // shadow_slot
        for (int i = 0; i < 24; i++) m->methods[i] = rd_u64_at(ib + (size_t)i * 8u);
        if (m->aux_i32 >= 0 && m->aux_i32 < SQ_SHADOW_MAX) {
            g_shadows[m->aux_i32].db_h = a[2];
            g_shadows[m->aux_i32].method = m->methods[22];
            g_shadows[m->aux_i32].live = (m->methods[22] != 0) ? 1 : 0;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return ASPF_SQ_OK;
}

static uint64_t sq_call_guest(uint64_t fn_va, uint32_t nargs, const uint64_t *args) {
    if (fn_va == 0 || g_cb_depth == 0) return 0;
    CbFrame f = g_cb_stk[g_cb_depth - 1u];
    if (!f.fn) return 0;
    return f.fn(f.ctx_h, fn_va, nargs, (uint64_t)(uintptr_t)args);
}

static void sq_destroy_token(uint8_t kind, uint64_t tok, int dtor_slot) {
    SqMeta m;
    memset(&m, 0, sizeof(m));
    bool synced = meta_take_copy(kind, tok, &m, true);
    evt_push(3u, kind, tok, synced ? 0u : 1u);
    if (synced && m.fn[dtor_slot] != 0) {
        uint64_t a[1] = { m.arg };
        (void)sq_call_guest(m.fn[dtor_slot], 1u, a);
    }
}

static uint64_t hook_meta_key(uint64_t db_h, uint32_t kind) {
    return (db_h << 4) ^ ((uint64_t)kind + 1u);
}

// ---- Per-connection single-slot hook trampolines ----

typedef struct { uint64_t key; uint64_t db_h; uint32_t kind; } SqHookTag;

static SqHookTag *hook_tag_alloc(uint64_t db_h, uint32_t kind) {
    SqHookTag *t = (SqHookTag *)calloc(1, sizeof(SqHookTag));
    if (t) { t->key = hook_meta_key(db_h, kind); t->db_h = db_h; t->kind = kind; }
    return t;
}

static void hook_tag_dtor(void *p) { free(p); }

static int sq_tramp_busy(void *ud, int count) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return 0;
    uint64_t a[2] = { m.arg, (uint64_t)(uint32_t)count };
    return (int)(int32_t)sq_call_guest(m.fn[0], 2u, a);
}
static int sq_tramp_progress(void *ud) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return 0;
    uint64_t a[1] = { m.arg };
    return (int)(int32_t)sq_call_guest(m.fn[0], 1u, a);
}
static int sq_tramp_commit(void *ud) { return sq_tramp_progress(ud); }
static void sq_tramp_rollback(void *ud) { (void)sq_tramp_progress(ud); }
static void sq_tramp_update(void *ud, int op, const char *db, const char *tbl, int64_t rowid) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return;
    uint64_t a[5] = { m.arg, (uint64_t)(uint32_t)op, (uint64_t)(uintptr_t)db, (uint64_t)(uintptr_t)tbl, (uint64_t)rowid };
    (void)sq_call_guest(m.fn[0], 5u, a);
}
static void sq_tramp_trace(void *ud, const char *sql) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return;
    uint64_t a[2] = { m.arg, (uint64_t)(uintptr_t)sql };
    (void)sq_call_guest(m.fn[0], 2u, a);
}
static int sq_tramp_trace_v2(unsigned mask, void *ud, void *p, void *x) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return 0;
    uint64_t ph = (uint64_t)(uintptr_t)p;
    if ((mask & 0x07u) != 0u && p != NULL) {
        uint64_t found = slab_find_by_ptr(p);
        if (found != 0) ph = found;
    }
    uint64_t a[4] = { (uint64_t)mask, m.arg, ph, (uint64_t)(uintptr_t)x };
    return (int)(int32_t)sq_call_guest(m.fn[0], 4u, a);
}
static void sq_tramp_profile(void *ud, const char *sql, uint64_t ns) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return;
    uint64_t a[3] = { m.arg, (uint64_t)(uintptr_t)sql, ns };
    (void)sq_call_guest(m.fn[0], 3u, a);
}
static int sq_tramp_auth(void *ud, int code, const char *a1, const char *a2, const char *a3, const char *a4) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return 0;
    uint64_t a[6] = { m.arg, (uint64_t)(uint32_t)code, (uint64_t)(uintptr_t)a1, (uint64_t)(uintptr_t)a2, (uint64_t)(uintptr_t)a3, (uint64_t)(uintptr_t)a4 };
    return (int)(int32_t)sq_call_guest(m.fn[0], 6u, a);
}
static int sq_tramp_wal(void *ud, void *db, const char *name, int pages) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return 0;
    uint64_t dbh = slab_find_by_ptr(db);
    uint64_t a[4] = { m.arg, dbh ? dbh : t->db_h, (uint64_t)(uintptr_t)name, (uint64_t)(uint32_t)pages };
    return (int)(int32_t)sq_call_guest(m.fn[0], 4u, a);
}
static void sq_tramp_coll_needed(void *ud, void *db, int rep, const void *name) {
    SqHookTag *t = (SqHookTag *)ud; SqMeta m;
    if (!t || !meta_take_copy(SQ_META_HOOK, t->key, &m, false) || !m.fn[0]) return;
    uint64_t dbh = slab_find_by_ptr(db);
    uint64_t a[4] = { m.arg, dbh ? dbh : t->db_h, (uint64_t)(uint32_t)rep, (uint64_t)(uintptr_t)name };
    (void)sq_call_guest(m.fn[0], 4u, a);
}

// ---- SQL functions, collations, typed pointers, autovacuum, clientdata ----

static void *(*g_fn_user_data)(void *) = NULL;

static void sq_func_invoke(void *ctx, int argc, void **argv, int slot) {
    if (!g_fn_user_data) g_fn_user_data = FN(void*(*)(void*), sq_sym("sqlite3_user_data"));
    uint64_t tok = g_fn_user_data ? (uint64_t)(uintptr_t)g_fn_user_data(ctx) : 0;
    SqMeta m;
    if (!tok || !meta_take_copy(SQ_META_FUNC, tok, &m, false) || !m.fn[slot]) return;
    uint64_t ctx_h = slab_alloc(ctx, STAG_CTX, 0);
    if (slot == 2 || slot == 3) { // xFinal / xValue: 1 arg
        uint64_t a[1] = { ctx_h };
        (void)sq_call_guest(m.fn[slot], 1u, a);
    } else {
        int n = argc < 0 ? 0 : (argc > 127 ? 127 : argc);
        uint64_t gargv[128];
        for (int i = 0; i < n; i++) gargv[i] = argv[i] ? slab_alloc(argv[i], STAG_VAL_BORROWED, ctx_h) : 0;
        uint64_t a[3] = { ctx_h, (uint64_t)(uint32_t)n, (uint64_t)(uintptr_t)gargv };
        (void)sq_call_guest(m.fn[slot], 3u, a);
    }
    slab_remove_by_owner(ctx_h);
    slab_free(ctx_h);
}
static void sq_tramp_xfunc(void *c, int n, void **v) { sq_func_invoke(c, n, v, 0); }
static void sq_tramp_xstep(void *c, int n, void **v) { sq_func_invoke(c, n, v, 1); }
static void sq_tramp_xfinal(void *c) { sq_func_invoke(c, 0, NULL, 2); }
static void sq_tramp_xvalue(void *c) { sq_func_invoke(c, 0, NULL, 3); }
static void sq_tramp_xinverse(void *c, int n, void **v) { sq_func_invoke(c, n, v, 4); }
static void sq_tramp_fdestroy(void *ud) { sq_destroy_token(SQ_META_FUNC, (uint64_t)(uintptr_t)ud, 5); }

static int sq_tramp_coll_cmp(void *ud, int n1, const void *s1, int n2, const void *s2) {
    SqMeta m;
    if (!meta_take_copy(SQ_META_COLL, (uint64_t)(uintptr_t)ud, &m, false) || !m.fn[0]) return 0;
    uint64_t a[5] = { m.arg, (uint64_t)(uint32_t)n1, (uint64_t)(uintptr_t)s1, (uint64_t)(uint32_t)n2, (uint64_t)(uintptr_t)s2 };
    return (int)(int32_t)sq_call_guest(m.fn[0], 5u, a);
}
static void sq_tramp_coll_dtor(void *ud) { sq_destroy_token(SQ_META_COLL, (uint64_t)(uintptr_t)ud, 1); }
static void sq_tramp_ptr_dtor(void *ud) { sq_destroy_token(SQ_META_PTR, (uint64_t)(uintptr_t)ud, 0); }
static void sq_tramp_cd_dtor(void *ud) { sq_destroy_token(SQ_META_CD, (uint64_t)(uintptr_t)ud, 0); }
static void sq_tramp_av_dtor(void *ud) { sq_destroy_token(SQ_META_AV, (uint64_t)(uintptr_t)ud, 1); }
static unsigned int sq_tramp_av(void *ud, const char *schema, unsigned int dbp, unsigned int fp, unsigned int bpp) {
    SqMeta m;
    if (!meta_take_copy(SQ_META_AV, (uint64_t)(uintptr_t)ud, &m, false) || !m.fn[0]) return 0;
    uint64_t a[5] = { m.arg, (uint64_t)(uintptr_t)schema, dbp, fp, bpp };
    return (unsigned int)sq_call_guest(m.fn[0], 5u, a);
}

// ---- R*Tree geometry callback ----

typedef struct { void *pContext; int nParam; double *aParam; void *pUser; void (*xDelUser)(void *); } SqRtreeGeom;
typedef struct { uint64_t fn_va; uint64_t user_arg; } SqRtreeUser;

static void sq_rtree_del_user(void *p) {
    SqRtreeUser *u = (SqRtreeUser *)p;
    if (!u) return;
    if (u->fn_va) { uint64_t a[1] = { u->user_arg }; (void)sq_call_guest(u->fn_va, 1u, a); }
    free(u);
}

static int sq_tramp_rtree_geom(SqRtreeGeom *g, int ncoord, double *coords, int *pres) {
    if (!g) return 21;
    uint64_t tok = (uint64_t)(uintptr_t)g->pContext;
    SqMeta m;
    if (!meta_take_copy(SQ_META_RTREE, tok, &m, false) || !m.fn[0]) return 1;
    SqRtreeUser *cur = (SqRtreeUser *)g->pUser;
    SqRtreeGeom gg;
    gg.pContext = (void *)(uintptr_t)m.arg;
    gg.nParam = g->nParam;
    gg.aParam = g->aParam;
    gg.pUser = cur ? (void *)(uintptr_t)cur->user_arg : NULL;
    gg.xDelUser = cur ? (void (*)(void *))(uintptr_t)cur->fn_va : NULL;
    uint64_t a[4] = { (uint64_t)(uintptr_t)&gg, (uint64_t)(uint32_t)ncoord, (uint64_t)(uintptr_t)coords, (uint64_t)(uintptr_t)pres };
    int rc = (int)(int32_t)sq_call_guest(m.fn[0], 4u, a);
    uint64_t new_fn = (uint64_t)(uintptr_t)gg.xDelUser;
    uint64_t new_u = (uint64_t)(uintptr_t)gg.pUser;
    if (new_fn != 0 || new_u != 0) {
        if (!cur) { cur = (SqRtreeUser *)calloc(1, sizeof(SqRtreeUser)); g->pUser = cur; }
        if (cur) { cur->fn_va = new_fn; cur->user_arg = new_u; g->xDelUser = sq_rtree_del_user; }
    }
    return rc;
}

// ---- Virtual table trampoline (`sqlite3_module` ABI) ----

typedef struct { const void *pModule; int nRef; char *zErrMsg; } SqNativeVtabHdr;
typedef struct { const void *pVtab; } SqNativeCurHdr;
typedef struct { int iVersion; void *m[24]; } SqNativeMod;

typedef struct {
    SqNativeMod native_mod;
    uint64_t tok;
    uint64_t db_h;
    int32_t shadow_slot;
} SqVtabMod;

typedef struct {
    SqNativeVtabHdr hdr;
    uint64_t guest_vtab;
    SqVtabMod *mod;
} SqVtab;

typedef struct {
    SqNativeCurHdr hdr;
    uint64_t guest_cur;
    SqVtab *vt;
} SqVtabCur;

enum {
    SQ_VT_SCOPE_NONE = 0,
    SQ_VT_SCOPE_CTOR = 1,
    SQ_VT_SCOPE_PLAN = 2,
    SQ_VT_SCOPE_FILTER = 3,
    SQ_VT_SCOPE_COLUMN = 4,
    SQ_VT_SCOPE_UPDATE = 5,
    SQ_VT_SCOPE_OTHER = 6,
    SQ_VT_SCOPE_MAX = 64
};

typedef struct {
    uint64_t kind;
    uint64_t a;
    uint64_t b;
    uint64_t c;
    const uint64_t *argv;
    uint32_t argv_len;
} SqVtabScope;

static _Thread_local SqVtabScope g_vt_stk[SQ_VT_SCOPE_MAX];
static _Thread_local uint32_t g_vt_depth = 0;
static _Thread_local uint32_t g_vt_overflow = 0;

static void vt_scope_push(uint64_t kind, uint64_t a, uint64_t b, uint64_t c, const uint64_t *argv, uint32_t argv_len) {
    if (g_vt_depth < SQ_VT_SCOPE_MAX) {
        SqVtabScope *sc = &g_vt_stk[g_vt_depth++];
        sc->kind = kind;
        sc->a = a;
        sc->b = b;
        sc->c = c;
        sc->argv = argv;
        sc->argv_len = argv_len;
    } else {
        g_vt_overflow++;
    }
}

static void vt_scope_pop(void) {
    if (g_vt_overflow > 0) {
        g_vt_overflow--;
    } else if (g_vt_depth > 0) {
        g_vt_depth--;
        memset(&g_vt_stk[g_vt_depth], 0, sizeof(g_vt_stk[0]));
    }
}

static int32_t handle_get_vtab_scope(uint8_t *ob, uint32_t oc, uint64_t *rep) {
    if (g_vt_depth == 0) {
        rep[0] = SQ_VT_SCOPE_NONE;
        return ASPF_SQ_OK;
    }
    const SqVtabScope *sc = &g_vt_stk[g_vt_depth - 1u];
    rep[0] = sc->kind;
    rep[1] = sc->a;
    rep[2] = sc->b;
    rep[3] = sc->c;
    if (sc->kind == SQ_VT_SCOPE_FILTER && sc->argv_len > 0 && sc->argv && ob) {
        uint32_t max_n = oc / 8u;
        uint32_t n = sc->argv_len < max_n ? sc->argv_len : max_n;
        if (n > 0) memcpy(ob, sc->argv, (size_t)n * 8u);
        rep[1] = n;
        rep[4] = n * 8u;
    }
    return ASPF_SQ_OK;
}

static int sq_vt_ctor(void *db, void *aux, int argc, const char *const *argv, SqNativeVtabHdr **out, char **err, int mi) {
    SqVtabMod *vm = (SqVtabMod *)aux; SqMeta m;
    if (!vm || !meta_take_copy(SQ_META_VTAB, vm->tok, &m, false) || !m.methods[mi]) return 1;
    uint64_t dbh = slab_find_by_ptr(db);
    if (!dbh) dbh = vm->db_h;
    uint64_t gvt = 0, gerr = 0;
    uint64_t a[6] = { dbh, m.arg, (uint64_t)(uint32_t)argc, (uint64_t)(uintptr_t)argv, (uint64_t)(uintptr_t)&gvt, (uint64_t)(uintptr_t)&gerr };
    vt_scope_push(SQ_VT_SCOPE_CTOR, dbh, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[mi], 6u, a);
    vt_scope_pop();
    if (err && gerr) *err = (char *)(uintptr_t)gerr;
    if (rc != 0 || !gvt) return rc ? rc : 1;
    SqVtab *sv = (SqVtab *)calloc(1, sizeof(SqVtab));
    if (!sv) return 7;
    sv->guest_vtab = gvt; sv->mod = vm;
    memcpy((uint8_t *)(uintptr_t)gvt, &m.extra, 8);
    int32_t zref = 0; memcpy((uint8_t *)(uintptr_t)gvt + 8, &zref, 4);
    *out = &sv->hdr;
    return 0;
}
static int sq_vt_create(void *d, void *x, int c, const char *const *v, SqNativeVtabHdr **o, char **e) { return sq_vt_ctor(d,x,c,v,o,e,0); }
static int sq_vt_connect(void *d, void *x, int c, const char *const *v, SqNativeVtabHdr **o, char **e) { return sq_vt_ctor(d,x,c,v,o,e,1); }
static int sq_vt_best_index(SqNativeVtabHdr *h, void *info) {
    SqVtab *sv = (SqVtab *)h; SqMeta m;
    if (!sv || !meta_take_copy(SQ_META_VTAB, sv->mod->tok, &m, false) || !m.methods[2]) return 1;
    int32_t nc = 0;
    if (info) memcpy(&nc, info, 4);
    uint64_t info_va = (uint64_t)(uintptr_t)info;
    uint64_t a[2] = { sv->guest_vtab, info_va };
    vt_scope_push(SQ_VT_SCOPE_PLAN, info_va, info_va, (uint64_t)(uint32_t)nc, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[2], 2u, a);
    vt_scope_pop();
    return rc;
}
static int sq_vt_dtor_fn(SqNativeVtabHdr *h, int mi) {
    SqVtab *sv = (SqVtab *)h; SqMeta m; int rc = 0;
    if (sv && meta_take_copy(SQ_META_VTAB, sv->mod->tok, &m, false) && m.methods[mi]) {
        uint64_t a[1] = { sv->guest_vtab };
        vt_scope_push(SQ_VT_SCOPE_OTHER, 0, 0, 0, NULL, 0);
        rc = (int)(int32_t)sq_call_guest(m.methods[mi], 1u, a);
        vt_scope_pop();
    }
    free(sv);
    return rc;
}
static int sq_vt_disconnect(SqNativeVtabHdr *h) { return sq_vt_dtor_fn(h, 3); }
static int sq_vt_destroy(SqNativeVtabHdr *h) { return sq_vt_dtor_fn(h, 4); }
static int sq_vt_open(SqNativeVtabHdr *h, SqNativeCurHdr **out) {
    SqVtab *sv = (SqVtab *)h; SqMeta m;
    if (!sv || !meta_take_copy(SQ_META_VTAB, sv->mod->tok, &m, false) || !m.methods[5]) return 1;
    int32_t nr = h->nRef; memcpy((uint8_t *)(uintptr_t)sv->guest_vtab + 8, &nr, 4);
    uint64_t gc = 0; uint64_t a[2] = { sv->guest_vtab, (uint64_t)(uintptr_t)&gc };
    vt_scope_push(SQ_VT_SCOPE_OTHER, 0, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[5], 2u, a);
    vt_scope_pop();
    if (rc != 0 || !gc) return rc ? rc : 1;
    SqVtabCur *sc = (SqVtabCur *)calloc(1, sizeof(SqVtabCur));
    if (!sc) return 7;
    sc->guest_cur = gc; sc->vt = sv;
    memcpy((uint8_t *)(uintptr_t)gc, &sv->guest_vtab, 8);
    *out = &sc->hdr;
    return 0;
}
static int sq_vt_close(SqNativeCurHdr *c) {
    SqVtabCur *sc = (SqVtabCur *)c; SqMeta m; int rc = 0;
    if (sc && meta_take_copy(SQ_META_VTAB, sc->vt->mod->tok, &m, false) && m.methods[6]) {
        uint64_t a[1] = { sc->guest_cur };
        vt_scope_push(SQ_VT_SCOPE_OTHER, 0, 0, 0, NULL, 0);
        rc = (int)(int32_t)sq_call_guest(m.methods[6], 1u, a);
        vt_scope_pop();
    }
    free(sc);
    return rc;
}
static int sq_vt_filter(SqNativeCurHdr *c, int inum, const char *istr, int argc, void **argv) {
    SqVtabCur *sc = (SqVtabCur *)c; SqMeta m;
    if (!sc || !meta_take_copy(SQ_META_VTAB, sc->vt->mod->tok, &m, false) || !m.methods[7]) return 1;
    int32_t nr = sc->vt->hdr.nRef; memcpy((uint8_t *)(uintptr_t)sc->vt->guest_vtab + 8, &nr, 4);
    int n = argc < 0 ? 0 : (argc > 127 ? 127 : argc);
    uint64_t scope = slab_alloc(c, STAG_CTX, 0);
    uint64_t gargv[128];
    for (int i = 0; i < n; i++) gargv[i] = argv[i] ? slab_alloc(argv[i], STAG_VAL_BORROWED, scope) : 0;
    uint64_t a[5] = { sc->guest_cur, (uint64_t)(uint32_t)inum, (uint64_t)(uintptr_t)istr, (uint64_t)(uint32_t)n, (uint64_t)(uintptr_t)gargv };
    vt_scope_push(SQ_VT_SCOPE_FILTER, 0, 0, 0, gargv, (uint32_t)n);
    int rc = (int)(int32_t)sq_call_guest(m.methods[7], 5u, a);
    vt_scope_pop();
    slab_remove_by_owner(scope); slab_free(scope);
    return rc;
}
static int sq_vt_next(SqNativeCurHdr *c) {
    SqVtabCur *sc = (SqVtabCur *)c; SqMeta m;
    if (!sc || !meta_take_copy(SQ_META_VTAB, sc->vt->mod->tok, &m, false) || !m.methods[8]) return 1;
    uint64_t a[1] = { sc->guest_cur };
    vt_scope_push(SQ_VT_SCOPE_OTHER, 0, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[8], 1u, a);
    vt_scope_pop();
    return rc;
}
static int sq_vt_eof(SqNativeCurHdr *c) {
    SqVtabCur *sc = (SqVtabCur *)c; SqMeta m;
    if (!sc || !meta_take_copy(SQ_META_VTAB, sc->vt->mod->tok, &m, false) || !m.methods[9]) return 1;
    uint64_t a[1] = { sc->guest_cur };
    vt_scope_push(SQ_VT_SCOPE_OTHER, 0, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[9], 1u, a);
    vt_scope_pop();
    return rc;
}
static int sq_vt_column(SqNativeCurHdr *c, void *ctx, int col) {
    SqVtabCur *sc = (SqVtabCur *)c; SqMeta m;
    if (!sc || !meta_take_copy(SQ_META_VTAB, sc->vt->mod->tok, &m, false) || !m.methods[10]) return 1;
    uint64_t ch = slab_alloc(ctx, STAG_CTX, 0);
    uint64_t a[3] = { sc->guest_cur, ch, (uint64_t)(uint32_t)col };
    vt_scope_push(SQ_VT_SCOPE_COLUMN, ch, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[10], 3u, a);
    vt_scope_pop();
    slab_remove_by_owner(ch); slab_free(ch);
    return rc;
}
static int sq_vt_rowid(SqNativeCurHdr *c, int64_t *out) {
    SqVtabCur *sc = (SqVtabCur *)c; SqMeta m;
    if (!sc || !meta_take_copy(SQ_META_VTAB, sc->vt->mod->tok, &m, false) || !m.methods[11]) return 1;
    uint64_t a[2] = { sc->guest_cur, (uint64_t)(uintptr_t)out };
    vt_scope_push(SQ_VT_SCOPE_OTHER, 0, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[11], 2u, a);
    vt_scope_pop();
    return rc;
}
static int sq_vt_update(SqNativeVtabHdr *h, int argc, void **argv, int64_t *rowid) {
    SqVtab *sv = (SqVtab *)h; SqMeta m;
    if (!sv || !meta_take_copy(SQ_META_VTAB, sv->mod->tok, &m, false) || !m.methods[12]) return 1;
    int32_t nr = h->nRef; memcpy((uint8_t *)(uintptr_t)sv->guest_vtab + 8, &nr, 4);
    int n = argc < 0 ? 0 : (argc > 127 ? 127 : argc);
    uint64_t scope = slab_alloc(h, STAG_CTX, 0);
    uint64_t gargv[128];
    for (int i = 0; i < n; i++) gargv[i] = argv[i] ? slab_alloc(argv[i], STAG_VAL_BORROWED, scope) : 0;
    uint64_t a[4] = { sv->guest_vtab, (uint64_t)(uint32_t)n, (uint64_t)(uintptr_t)gargv, (uint64_t)(uintptr_t)rowid };
    vt_scope_push(SQ_VT_SCOPE_UPDATE, sv->mod->db_h, 0, 0, NULL, 0);
    int rc = (int)(int32_t)sq_call_guest(m.methods[12], 4u, a);
    vt_scope_pop();
    slab_remove_by_owner(scope); slab_free(scope);
    return rc;
}
static void sq_vt_mod_destroy(void *ud) {
    SqVtabMod *vm = (SqVtabMod *)ud;
    if (!vm) return;
    sq_destroy_token(SQ_META_VTAB, vm->tok, 0);
    free(vm);
}

// ---- VFS bridge trampoline (`sqlite3_vfs` / `sqlite3_io_methods` ABI) ----

typedef struct { int iVersion; void *m[18]; } SqIoMethods;
typedef struct { const SqIoMethods *pMethods; } SqFileHdr;
typedef struct {
    int iVersion, szOsFile, mxPathname;
    void *pNext;
    const char *zName;
    void *pAppData;
    void *m[16];
} SqNativeVfs;

typedef struct {
    SqNativeVfs native_vfs;
    uint64_t bridge_id;
    uint64_t guest_vfs_va;
    int32_t guest_file_size;
    uint64_t methods[16];
    char priv_name[128];
} SqVfsBridge;

typedef struct {
    SqFileHdr hdr;
    SqIoMethods io;
    uint64_t guest_file;
    uint64_t guest_io[13];
    SqVfsBridge *vfs;
    uint64_t journal_name;
} SqFileBridge;

#define SQ_FILES_CAP 1024
static uintptr_t g_sq_files[SQ_FILES_CAP];
static uint64_t g_sq_gfiles[SQ_FILES_CAP];

static void sq_file_reg(void *nat, uint64_t gva) {
    pthread_mutex_lock(&g_slab_mu);
    for (int i = 0; i < SQ_FILES_CAP; i++) {
        if (g_sq_files[i] == (uintptr_t)nat || (gva && g_sq_files[i] == 0)) {
            g_sq_files[i] = gva ? (uintptr_t)nat : 0;
            g_sq_gfiles[i] = gva;
            break;
        }
    }
    evt_push_locked(1u, (uint64_t)(uintptr_t)nat, gva, 0);
    pthread_mutex_unlock(&g_slab_mu);
}

static uint64_t sq_file_lookup(void *nat) {
    pthread_mutex_lock(&g_slab_mu);
    uint64_t r = 0;
    for (int i = 0; i < SQ_FILES_CAP; i++) {
        if (g_sq_files[i] == (uintptr_t)nat) { r = g_sq_gfiles[i]; break; }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return r;
}

static int sq_io_close(SqFileHdr *f) {
    SqFileBridge *sf = (SqFileBridge *)f;
    int rc = 0;
    if (sf->guest_io[0]) { uint64_t a[1] = { sf->guest_file }; rc = (int)(int32_t)sq_call_guest(sf->guest_io[0], 1u, a); }
    sq_file_reg(sf, 0);
    if (sf->journal_name) evt_push(2u, sf->journal_name, 0, 2ULL << 56);
    free((void *)(uintptr_t)sf->guest_file);
    sf->guest_file = 0;
    return rc;
}
static int sq_io_read(SqFileHdr *f, void *b, int n, int64_t off) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[4] = { sf->guest_file, (uint64_t)(uintptr_t)b, (uint64_t)(uint32_t)n, (uint64_t)off };
    return (int)(int32_t)sq_call_guest(sf->guest_io[1], 4u, a);
}
static int sq_io_write(SqFileHdr *f, const void *b, int n, int64_t off) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[4] = { sf->guest_file, (uint64_t)(uintptr_t)b, (uint64_t)(uint32_t)n, (uint64_t)off };
    return (int)(int32_t)sq_call_guest(sf->guest_io[2], 4u, a);
}
static int sq_io_truncate(SqFileHdr *f, int64_t sz) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[2] = { sf->guest_file, (uint64_t)sz };
    return (int)(int32_t)sq_call_guest(sf->guest_io[3], 2u, a);
}
static int sq_io_sync(SqFileHdr *f, int fl) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[2] = { sf->guest_file, (uint64_t)(uint32_t)fl };
    return (int)(int32_t)sq_call_guest(sf->guest_io[4], 2u, a);
}
static int sq_io_filesize(SqFileHdr *f, int64_t *sz) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[2] = { sf->guest_file, (uint64_t)(uintptr_t)sz };
    return (int)(int32_t)sq_call_guest(sf->guest_io[5], 2u, a);
}
static int sq_io_lock(SqFileHdr *f, int lv) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[2] = { sf->guest_file, (uint64_t)(uint32_t)lv };
    return (int)(int32_t)sq_call_guest(sf->guest_io[6], 2u, a);
}
static int sq_io_unlock(SqFileHdr *f, int lv) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[2] = { sf->guest_file, (uint64_t)(uint32_t)lv };
    return (int)(int32_t)sq_call_guest(sf->guest_io[7], 2u, a);
}
static int sq_io_chk_res(SqFileHdr *f, int *out) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[2] = { sf->guest_file, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(sf->guest_io[8], 2u, a);
}
static int sq_io_fctl(SqFileHdr *f, int op, void *arg) {
    SqFileBridge *sf = (SqFileBridge *)f;
    uint64_t a[3] = { sf->guest_file, (uint64_t)(uint32_t)op, (uint64_t)(uintptr_t)arg };
    return (int)(int32_t)sq_call_guest(sf->guest_io[9], 3u, a);
}
static int sq_io_sector(SqFileHdr *f) {
    SqFileBridge *sf = (SqFileBridge *)f;
    if (!sf->guest_io[10]) return 4096;
    uint64_t a[1] = { sf->guest_file };
    return (int)(int32_t)sq_call_guest(sf->guest_io[10], 1u, a);
}
static int sq_io_devchar(SqFileHdr *f) {
    SqFileBridge *sf = (SqFileBridge *)f;
    if (!sf->guest_io[11]) return 0;
    uint64_t a[1] = { sf->guest_file };
    return (int)(int32_t)sq_call_guest(sf->guest_io[11], 1u, a);
}

static int sq_vfs_open(SqNativeVfs *nv, const char *name, SqFileHdr *file, int flags, int *out_flags) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    SqFileBridge *sf = (SqFileBridge *)file;
    memset(sf, 0, sizeof(*sf));
    sf->vfs = vb;
    if (vb->guest_file_size < 8) return 14;
    void *gf = calloc(1, (size_t)vb->guest_file_size);
    if (!gf) return 7;
    sf->guest_file = (uint64_t)(uintptr_t)gf;
    if ((flags & 0x080800) != 0 && name) {
        sf->journal_name = (uint64_t)(uintptr_t)name;
        evt_push(2u, sf->journal_name, 0, sf->guest_file | (1ULL << 56));
    }
    uint64_t a[5] = { vb->guest_vfs_va, (uint64_t)(uintptr_t)name, sf->guest_file, (uint64_t)(uint32_t)flags, (uint64_t)(uintptr_t)out_flags };
    int rc = (int)(int32_t)sq_call_guest(vb->methods[0], 5u, a);
    uint64_t pm = 0; memcpy(&pm, gf, 8);
    if (rc != 0 || pm == 0) {
        if (pm != 0) {
            uint64_t cl = 0; memcpy(&cl, (uint8_t *)(uintptr_t)pm + 8, 8);
            if (cl) { uint64_t ca[1] = { sf->guest_file }; (void)sq_call_guest(cl, 1u, ca); }
        }
        if (sf->journal_name) evt_push(2u, sf->journal_name, 0, 2ULL << 56);
        free(gf); sf->guest_file = 0;
        return rc ? rc : 14;
    }
    int32_t iver = 1; memcpy(&iver, (uint8_t *)(uintptr_t)pm, 4);
    for (int i = 0; i < 12; i++) memcpy(&sf->guest_io[i], (uint8_t *)(uintptr_t)pm + 8 + (size_t)i * 8u, 8);
    sf->io.iVersion = iver >= 1 ? 1 : iver;
    sf->io.m[0] = (void *)(uintptr_t)sq_io_close;
    sf->io.m[1] = (void *)(uintptr_t)sq_io_read;
    sf->io.m[2] = (void *)(uintptr_t)sq_io_write;
    sf->io.m[3] = (void *)(uintptr_t)sq_io_truncate;
    sf->io.m[4] = (void *)(uintptr_t)sq_io_sync;
    sf->io.m[5] = (void *)(uintptr_t)sq_io_filesize;
    sf->io.m[6] = (void *)(uintptr_t)sq_io_lock;
    sf->io.m[7] = (void *)(uintptr_t)sq_io_unlock;
    sf->io.m[8] = (void *)(uintptr_t)sq_io_chk_res;
    sf->io.m[9] = (void *)(uintptr_t)sq_io_fctl;
    sf->io.m[10] = (void *)(uintptr_t)sq_io_sector;
    sf->io.m[11] = (void *)(uintptr_t)sq_io_devchar;
    sf->hdr.pMethods = &sf->io;
    sq_file_reg(sf, sf->guest_file);
    if ((flags & 0x100) != 0 && name) {
        const char *(*fn_j)(const char *) = FN(const char*(*)(const char*), sq_sym("sqlite3_filename_journal"));
        const char *(*fn_w)(const char *) = FN(const char*(*)(const char*), sq_sym("sqlite3_filename_wal"));
        if (fn_j) { const char *jp = fn_j(name); if (jp) evt_push(2u, (uint64_t)(uintptr_t)jp, sf->guest_file, 0); }
        if (fn_w) { const char *wp = fn_w(name); if (wp) evt_push(2u, (uint64_t)(uintptr_t)wp, sf->guest_file, 0); }
    }
    return 0;
}
static int sq_vfs_delete(SqNativeVfs *nv, const char *n, int sd) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[3] = { vb->guest_vfs_va, (uint64_t)(uintptr_t)n, (uint64_t)(uint32_t)sd };
    return (int)(int32_t)sq_call_guest(vb->methods[1], 3u, a);
}
static int sq_vfs_access(SqNativeVfs *nv, const char *n, int fl, int *out) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[4] = { vb->guest_vfs_va, (uint64_t)(uintptr_t)n, (uint64_t)(uint32_t)fl, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(vb->methods[2], 4u, a);
}
static int sq_vfs_fullpath(SqNativeVfs *nv, const char *n, int nout, char *out) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[4] = { vb->guest_vfs_va, (uint64_t)(uintptr_t)n, (uint64_t)(uint32_t)nout, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(vb->methods[3], 4u, a);
}
static int sq_vfs_random(SqNativeVfs *nv, int nb, char *out) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[3] = { vb->guest_vfs_va, (uint64_t)(uint32_t)nb, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(vb->methods[8], 3u, a);
}
static int sq_vfs_sleep(SqNativeVfs *nv, int us) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[2] = { vb->guest_vfs_va, (uint64_t)(uint32_t)us };
    return (int)(int32_t)sq_call_guest(vb->methods[9], 2u, a);
}
static int sq_vfs_time(SqNativeVfs *nv, double *out) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[2] = { vb->guest_vfs_va, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(vb->methods[10], 2u, a);
}
static int sq_vfs_lasterr(SqNativeVfs *nv, int n, char *out) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[3] = { vb->guest_vfs_va, (uint64_t)(uint32_t)n, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(vb->methods[11], 3u, a);
}
static int sq_vfs_time64(SqNativeVfs *nv, int64_t *out) {
    SqVfsBridge *vb = (SqVfsBridge *)nv;
    uint64_t a[2] = { vb->guest_vfs_va, (uint64_t)(uintptr_t)out };
    return (int)(int32_t)sq_call_guest(vb->methods[12], 2u, a);
}
