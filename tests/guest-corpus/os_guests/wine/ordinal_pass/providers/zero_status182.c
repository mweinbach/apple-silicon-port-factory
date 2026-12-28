// Dynamic Win64 guest checks for windows.storage.dll:
// - STORAGE_CStatusProvider_CreateInstance (IInfoBarMessage)
// - CFileOperationRecorder_CreateInstance (IFileOperationProgressSink + IFileOperationRecorder)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define HR_UNEXPECTED           ((HRESULT)0x8000FFFFL)
#define HR_ACCESSDENIED         ((HRESULT)0x80070005L)
#define HR_ABORT                ((HRESULT)0x80004004L)

#define CLSCTX_INPROC_SERVER_V  1u
#define REGCLS_MULTIPLEUSE_V    1u
#define MF_BYPOSITION_V         0x0400u
#define GUARD_STRIDE            0x4000u

#define RECORDER_COPY           1u
#define RECORDER_MOVE           2u
#define RECORDER_RENAME         4u
#define RECORDER_NEW            8u

typedef struct {
    const GUID *pguidMessage;
    UINT idsMessage;
    UINT idMenu;
} raw_infobar_status_msg;

_Static_assert(sizeof(raw_infobar_status_msg) == 16, "INFOBAR_STATUS_MESSAGE size");

typedef struct {
    void **vt;
} com_iface;

static const GUID k_iid_unknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_classfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_malloc_spy = {
    0x0000001Du, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_infobar_msg = {
    0xB38DB1EBu, 0xACC8u, 0x4259u, {0xA7, 0xDE, 0x3D, 0x17, 0x29, 0x0C, 0x43, 0xA1}};
static const GUID k_iid_infobar_mgr = {
    0x9040E4E1u, 0x1EF9u, 0x4949u, {0xA3, 0x79, 0x36, 0xBC, 0x09, 0x5D, 0x1C, 0xE4}};
static const GUID k_clsid_infobar_mgr = {
    0x819D1334u, 0x9D74u, 0x4254u, {0x9A, 0xC8, 0xDC, 0x74, 0x5E, 0xBC, 0x53, 0x86}};
static const GUID k_iid_fops = {
    0x04B0F1A7u, 0x9490u, 0x44BCu, {0x96, 0xE1, 0x42, 0x96, 0xA3, 0x12, 0x52, 0xE2}};
static const GUID k_iid_recorder = {
    0xD1FE07FBu, 0x0BEDu, 0x4440u, {0x95, 0x30, 0x8F, 0x7E, 0xA1, 0x71, 0x8A, 0x37}};
static const GUID k_iid_parent_and_item = {
    0xB3A4B685u, 0xB685u, 0x4805u, {0x99, 0xD9, 0x5D, 0xEA, 0xD2, 0x87, 0x32, 0x36}};
static const GUID k_iid_shell_item = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_msg_guid = {
    0x7A96613Cu, 0xC5CDu, 0x4B54u, {0x86, 0x0F, 0x94, 0x1E, 0xD0, 0x6B, 0x16, 0x6C}};

// Target exports.
typedef HRESULT (WINAPI *pfn_status_create)(const raw_infobar_status_msg *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_recorder_create)(const void *, DWORD, const GUID *, void **);

// Support APIs.
typedef HRESULT (WINAPI *pfn_co_init_ex)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit)(void);
typedef HRESULT (WINAPI *pfn_co_reg_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class)(DWORD);
typedef HRESULT (WINAPI *pfn_co_reg_spy)(void *);
typedef HRESULT (WINAPI *pfn_co_revoke_spy)(void);
typedef void *  (WINAPI *pfn_co_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_co_free)(void *);
typedef BOOL    (WINAPI *pfn_destroy_menu)(HMENU);
typedef BOOL    (WINAPI *pfn_is_menu)(HMENU);
typedef int     (WINAPI *pfn_get_menu_count)(HMENU);
typedef UINT    (WINAPI *pfn_get_menu_id)(HMENU, int);
typedef int     (WINAPI *pfn_get_menu_str_w)(HMENU, UINT, LPWSTR, int, UINT);
typedef HANDLE  (WINAPI *pfn_begin_res_w)(LPCWSTR, BOOL);
typedef BOOL    (WINAPI *pfn_update_res_w)(HANDLE, LPCWSTR, LPCWSTR, WORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *pfn_end_res_w)(HANDLE, BOOL);
typedef BOOL    (WINAPI *pfn_set_dll_dir_w)(LPCWSTR);

// COM vtable method types.
typedef HRESULT (WINAPI *m_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *m_ref)(void *);
typedef HRESULT (WINAPI *m_ib_get_id)(void *, GUID *, int *);
typedef HRESULT (WINAPI *m_ib_get_msg)(void *, LPWSTR *);
typedef HRESULT (WINAPI *m_ib_create_menu)(void *, HMENU *);
typedef HRESULT (WINAPI *m_ib_handle_menu)(void *, HWND, int);

typedef HRESULT (WINAPI *m_fops_0)(void *);
typedef HRESULT (WINAPI *m_fops_1)(void *, HRESULT);
typedef HRESULT (WINAPI *m_fops_2)(void *, DWORD, void *);
typedef HRESULT (WINAPI *m_fops_2u)(void *, UINT, UINT);
typedef HRESULT (WINAPI *m_fops_3)(void *, DWORD, void *, LPCWSTR);
typedef HRESULT (WINAPI *m_fops_4)(void *, DWORD, void *, void *, LPCWSTR);
typedef HRESULT (WINAPI *m_fops_post_del)(void *, DWORD, void *, HRESULT, void *);
typedef HRESULT (WINAPI *m_fops_post_ren)(void *, DWORD, void *, LPCWSTR, HRESULT, void *);
typedef HRESULT (WINAPI *m_fops_post_mc)(void *, DWORD, void *, void *, LPCWSTR, HRESULT, void *);
typedef HRESULT (WINAPI *m_fops_post_new)(void *, DWORD, void *, LPCWSTR, LPCWSTR, DWORD, HRESULT, void *);
typedef HRESULT (WINAPI *m_rec_get_results)(void *, UINT *, void ***);

static pfn_co_alloc g_co_alloc = NULL;
static pfn_co_free g_co_free = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT call_qi(void *obj, const GUID *iid, void **out) {
    return ((m_qi)((com_iface *)obj)->vt[0])(obj, iid, out);
}

static ULONG call_addref(void *obj) {
    return ((m_ref)((com_iface *)obj)->vt[1])(obj);
}

static ULONG call_release(void *obj) {
    return ((m_ref)((com_iface *)obj)->vt[2])(obj);
}

static void put16(BYTE *p, WORD v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put32(BYTE *p, DWORD v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static DWORD build_str_block(BYTE *buf, UINT slot, const WCHAR *text) {
    BYTE *p = buf;
    for (UINT i = 0; i < 16u; ++i) {
        if (i == slot && text) {
            WORD len = (WORD)wcslen(text);
            put16(p, len);
            p += 2;
            memcpy(p, text, (size_t)len * sizeof(WCHAR));
            p += (size_t)len * sizeof(WCHAR);
        } else {
            put16(p, 0);
            p += 2;
        }
    }
    return (DWORD)(p - buf);
}

static DWORD append_wstr_z(BYTE *p, const WCHAR *s) {
    size_t n = wcslen(s) + 1u;
    memcpy(p, s, n * sizeof(WCHAR));
    return (DWORD)(n * sizeof(WCHAR));
}

static DWORD build_popup_menu_template(BYTE *buf) {
    BYTE *p = buf;
    put16(p, 0); p += 2; // version
    put16(p, 0); p += 2; // offset
    put16(p, 0x0090); p += 2; // MF_POPUP | MF_END
    p += append_wstr_z(p, L"Root");
    put16(p, 0x0000); p += 2; // child 0
    put16(p, 101); p += 2;
    p += append_wstr_z(p, L"ActionOne");
    put16(p, 0x0080); p += 2; // child 1 | MF_END
    put16(p, 102); p += 2;
    p += append_wstr_z(p, L"ActionTwo");
    return (DWORD)(p - buf);
}

static DWORD build_flat_menu_template(BYTE *buf) {
    BYTE *p = buf;
    put16(p, 0); p += 2;
    put16(p, 0); p += 2;
    put16(p, 0x0080); p += 2; // MF_END, not popup
    put16(p, 201); p += 2;
    p += append_wstr_z(p, L"FlatOnly");
    return (DWORD)(p - buf);
}

// ---------------------------------------------------------------------------
// Guest COM mock 1: IOleCommandTarget
// ---------------------------------------------------------------------------
typedef struct {
    void **vt;
    LONG refs;
    DWORD addref_count;
    DWORD release_count;
    DWORD exec_count;
    DWORD last_cmd_id;
    int saw_guid;
    GUID last_guid;
    HRESULT exec_hr;
    int addref_zero;
    void *protect_on_addref;
    void *reenter_release_sp;
    ULONG reenter_rel1;
    ULONG reenter_rel2;
    ULONG reenter_add;
    HRESULT reenter_mid_hr;
    void *teardown_sp;
    m_ref teardown_rel_fn;
    m_ref teardown_add_fn;
    m_ib_handle_menu teardown_hm_fn;
    DWORD teardown_ran;
    ULONG teardown_rel_ret;
    ULONG teardown_add_ret;
    HRESULT teardown_hm_hr;
} mock_cmd_target;

static HRESULT WINAPI mcmd_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown)) {
        mock_cmd_target *m = (mock_cmd_target *)self;
        m->refs++;
        m->addref_count++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mcmd_addref(void *self) {
    mock_cmd_target *m = (mock_cmd_target *)self;
    m->addref_count++;
    if (m->addref_zero) return 0u;
    if (m->protect_on_addref) {
        void *pg = m->protect_on_addref;
        m->protect_on_addref = NULL;
        DWORD old = 0;
        VirtualProtect(pg, GUARD_STRIDE, PAGE_READONLY, &old);
    }
    return (ULONG)(++m->refs);
}

static ULONG WINAPI mcmd_release(void *self) {
    mock_cmd_target *m = (mock_cmd_target *)self;
    m->release_count++;
    if (m->teardown_sp) {
        void *sp = m->teardown_sp;
        m->teardown_sp = NULL;
        m->teardown_ran = 1u;
        m->teardown_rel_ret = m->teardown_rel_fn(sp);
        m->teardown_add_ret = m->teardown_add_fn(sp);
        m->teardown_hm_hr = m->teardown_hm_fn(sp, NULL, 1);
    }
    return (ULONG)(--m->refs);
}

static HRESULT WINAPI mcmd_query_status(void *self, const GUID *g, ULONG c, void *cmds, void *txt) {
    (void)self; (void)g; (void)c; (void)cmds; (void)txt;
    return S_OK;
}

static HRESULT WINAPI mcmd_exec(
    void *self, const GUID *pguid, DWORD cmd_id, DWORD opt, void *pva_in, void *pva_out) {
    mock_cmd_target *m = (mock_cmd_target *)self;
    if (opt != 0 || pva_in != NULL || pva_out != NULL) return E_INVALIDARG;
    m->exec_count++;
    m->last_cmd_id = cmd_id;
    if (pguid) {
        m->saw_guid = 1;
        memcpy(&m->last_guid, pguid, sizeof(GUID));
    } else {
        m->saw_guid = 0;
    }
    if (m->reenter_release_sp) {
        void *sp = m->reenter_release_sp;
        m->reenter_release_sp = NULL;
        m_ref fn_add = (m_ref)((com_iface *)sp)->vt[1];
        m_ref fn_rel = (m_ref)((com_iface *)sp)->vt[2];
        m_ib_get_id fn_mid = (m_ib_get_id)((com_iface *)sp)->vt[3];
        // Double reentrant Release must not eat the active method's Arc pin.
        m->reenter_rel1 = fn_rel(sp);
        m->reenter_rel2 = fn_rel(sp);
        m->reenter_add = fn_add(sp);
        GUID gtmp;
        int ftmp = 0;
        m->reenter_mid_hr = fn_mid(sp, &gtmp, &ftmp);
    }
    return m->exec_hr;
}

static void *g_mcmd_vt[5] = {
    (void *)mcmd_qi,
    (void *)mcmd_addref,
    (void *)mcmd_release,
    (void *)mcmd_query_status,
    (void *)mcmd_exec,
};

// ---------------------------------------------------------------------------
// Guest COM mock 2: IInfoBarManager + IClassFactory for CLSID_InfoBarManager
// ---------------------------------------------------------------------------
static HRESULT g_ibm_enabled_hr = S_OK;
static DWORD g_ibm_calls = 0;
static WCHAR g_ibm_last_guid[64] = {0};
static void *g_ibm_reenter_release_sp = NULL;
static ULONG g_ibm_rel1 = 99u;
static ULONG g_ibm_rel2 = 99u;
static ULONG g_ibm_add = 99u;
static void *g_ibm_protect_page = NULL;

typedef struct {
    void **vt;
    LONG refs;
} mock_ibm;

static HRESULT WINAPI mibm_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_infobar_mgr)) {
        ((mock_ibm *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mibm_addref(void *self) {
    return (ULONG)(++((mock_ibm *)self)->refs);
}

static ULONG WINAPI mibm_release(void *self) {
    mock_ibm *m = (mock_ibm *)self;
    ULONG r = (ULONG)(--m->refs);
    if (r == 0) free(m);
    return r;
}

static HRESULT WINAPI mibm_unused(void *self, LPCWSTR s) {
    (void)self; (void)s;
    return S_OK;
}

static HRESULT WINAPI mibm_is_enabled(void *self, LPCWSTR psz_guid) {
    (void)self;
    g_ibm_calls++;
    if (psz_guid) {
        wcsncpy(g_ibm_last_guid, psz_guid, 63);
        g_ibm_last_guid[63] = 0;
    } else {
        g_ibm_last_guid[0] = 0;
    }
    if (g_ibm_protect_page) {
        void *pg = g_ibm_protect_page;
        g_ibm_protect_page = NULL;
        DWORD old = 0;
        VirtualProtect(pg, GUARD_STRIDE, PAGE_READONLY, &old);
    }
    if (g_ibm_reenter_release_sp) {
        void *sp = g_ibm_reenter_release_sp;
        g_ibm_reenter_release_sp = NULL;
        m_ref fn_add = (m_ref)((com_iface *)sp)->vt[1];
        m_ref fn_rel = (m_ref)((com_iface *)sp)->vt[2];
        g_ibm_rel1 = fn_rel(sp);
        g_ibm_rel2 = fn_rel(sp);
        g_ibm_add = fn_add(sp);
    }
    return g_ibm_enabled_hr;
}

static void *g_mibm_vt[5] = {
    (void *)mibm_qi,
    (void *)mibm_addref,
    (void *)mibm_release,
    (void *)mibm_unused,
    (void *)mibm_is_enabled,
};

typedef struct {
    void **vt;
    LONG refs;
} mock_ibf;

static HRESULT WINAPI mibf_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_classfactory)) {
        ((mock_ibf *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mibf_addref(void *self) {
    return (ULONG)(++((mock_ibf *)self)->refs);
}

static ULONG WINAPI mibf_release(void *self) {
    return (ULONG)(--((mock_ibf *)self)->refs);
}

static HRESULT WINAPI mibf_create(void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (outer) return E_NOINTERFACE;
    mock_ibm *m = (mock_ibm *)calloc(1, sizeof(mock_ibm));
    if (!m) return E_OUTOFMEMORY;
    m->vt = g_mibm_vt;
    m->refs = 1;
    HRESULT hr = mibm_qi(m, riid, ppv);
    mibm_release(m);
    return hr;
}

static HRESULT WINAPI mibf_lock(void *self, BOOL lock) {
    (void)self; (void)lock;
    return S_OK;
}

static void *g_mibf_vt[5] = {
    (void *)mibf_qi,
    (void *)mibf_addref,
    (void *)mibf_release,
    (void *)mibf_create,
    (void *)mibf_lock,
};

// ---------------------------------------------------------------------------
// Guest COM mock 3: IShellItem + IParentAndItem for CFileOperationRecorder
// ---------------------------------------------------------------------------
static size_t make_pidl_buf(BYTE *dst, const char *tag) {
    size_t len = strlen(tag);
    WORD cb = (WORD)(2u + len);
    put16(dst, cb);
    memcpy(dst + 2, tag, len);
    put16(dst + 2 + len, 0);
    return (size_t)cb + 2u;
}

static BYTE *dup_cotask_pidl(const BYTE *src, size_t n) {
    BYTE *p = (BYTE *)g_co_alloc(n);
    if (p) memcpy(p, src, n);
    return p;
}

typedef struct {
    void **vt;
    LONG refs;
    const BYTE *parent_pidl;
    size_t parent_len;
    const BYTE *child_pidl;
    size_t child_len;
    HRESULT qi_hr;
    HRESULT get_hr;
    void *reenter_rec;
    HRESULT reenter_hr;
    int alias_child_to_parent;
    void *reenter_release_sink;
    ULONG reenter_rel1;
    ULONG reenter_rel2;
} mock_shell_item;

static HRESULT WINAPI msi_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    mock_shell_item *m = (mock_shell_item *)self;
    if (guid_eq(riid, &k_iid_parent_and_item)) {
        if (m->qi_hr < 0) return m->qi_hr;
        m->refs++;
        *ppv = self;
        return S_OK;
    }
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_shell_item)) {
        m->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI msi_addref(void *self) {
    return (ULONG)(++((mock_shell_item *)self)->refs);
}

static ULONG WINAPI msi_release(void *self) {
    return (ULONG)(--((mock_shell_item *)self)->refs);
}

static HRESULT WINAPI msi_set_pai(void *self, const void *p, void *sf, const void *c) {
    (void)self; (void)p; (void)sf; (void)c;
    return S_OK;
}

static HRESULT WINAPI msi_get_pai(void *self, void **pp_parent, void **pp_sf, void **pp_child) {
    (void)pp_sf;
    mock_shell_item *m = (mock_shell_item *)self;
    if (m->reenter_rec) {
        void *rec = m->reenter_rec;
        m->reenter_rec = NULL;
        UINT cnt = 99u;
        void **arr = NULL;
        m->reenter_hr = ((m_rec_get_results)((com_iface *)rec)->vt[3])(rec, &cnt, &arr);
        if (m->reenter_hr >= 0 && arr) g_co_free(arr);
    }
    if (m->reenter_release_sink) {
        void *sink = m->reenter_release_sink;
        m->reenter_release_sink = NULL;
        m_ref fn_rel = (m_ref)((com_iface *)sink)->vt[2];
        m->reenter_rel1 = fn_rel(sink);
        m->reenter_rel2 = fn_rel(sink);
    }
    if (m->get_hr < 0) return m->get_hr;
    if (m->alias_child_to_parent) {
        BYTE *shared = dup_cotask_pidl(m->parent_pidl, m->parent_len);
        if (pp_parent) *pp_parent = shared;
        if (pp_child) *pp_child = shared;
        return S_OK;
    }
    if (pp_parent) *pp_parent = dup_cotask_pidl(m->parent_pidl, m->parent_len);
    if (pp_child) *pp_child = dup_cotask_pidl(m->child_pidl, m->child_len);
    return S_OK;
}

static void *g_msi_vt[5] = {
    (void *)msi_qi,
    (void *)msi_addref,
    (void *)msi_release,
    (void *)msi_set_pai,
    (void *)msi_get_pai,
};

// ---------------------------------------------------------------------------
// Guest COM mock 4: IMallocSpy (15 vtable slots) for OOM & output revalidation rollback
// ---------------------------------------------------------------------------
typedef struct {
    void **vt;
    LONG refs;
    DWORD alloc_seq;
    DWORD fail_on_seq;
    DWORD protect_on_seq;
    void *protect_page;
} mock_malloc_spy;

static HRESULT WINAPI mspy_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_malloc_spy)) {
        ((mock_malloc_spy *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mspy_addref(void *self) {
    return (ULONG)(++((mock_malloc_spy *)self)->refs);
}

static ULONG WINAPI mspy_release(void *self) {
    return (ULONG)(--((mock_malloc_spy *)self)->refs);
}

static SIZE_T WINAPI mspy_pre_alloc(void *self, SIZE_T req) {
    mock_malloc_spy *s = (mock_malloc_spy *)self;
    s->alloc_seq++;
    if (s->fail_on_seq != 0u && s->alloc_seq == s->fail_on_seq) {
        return 0u;
    }
    return req;
}

static void * WINAPI mspy_post_alloc(void *self, void *actual) {
    mock_malloc_spy *s = (mock_malloc_spy *)self;
    if (s->protect_on_seq != 0u && s->alloc_seq == s->protect_on_seq && s->protect_page) {
        void *pg = s->protect_page;
        s->protect_page = NULL;
        DWORD old = 0;
        VirtualProtect(pg, GUARD_STRIDE, PAGE_READONLY, &old);
    }
    return actual;
}

static void * WINAPI mspy_pre_free(void *self, void *req, BOOL spyed) {
    (void)self; (void)spyed;
    return req;
}

static void WINAPI mspy_post_free(void *self, BOOL spyed) {
    (void)self; (void)spyed;
}

static SIZE_T WINAPI mspy_pre_realloc(void *self, void *req, SIZE_T cb, void **new_req, BOOL spyed) {
    (void)self; (void)spyed;
    if (new_req) *new_req = req;
    return cb;
}

static void * WINAPI mspy_post_realloc(void *self, void *actual, BOOL spyed) {
    (void)self; (void)spyed;
    return actual;
}

static void * WINAPI mspy_pre_get_size(void *self, void *req, BOOL spyed) {
    (void)self; (void)spyed;
    return req;
}

static SIZE_T WINAPI mspy_post_get_size(void *self, SIZE_T cb, BOOL spyed) {
    (void)self; (void)spyed;
    return cb;
}

static void * WINAPI mspy_pre_did_alloc(void *self, void *req, BOOL spyed) {
    (void)self; (void)spyed;
    return req;
}

static int WINAPI mspy_post_did_alloc(void *self, void *req, BOOL spyed, int actual) {
    (void)self; (void)req; (void)spyed;
    return actual;
}

static void WINAPI mspy_pre_minimize(void *self) {
    (void)self;
}

static void WINAPI mspy_post_minimize(void *self) {
    (void)self;
}

static void *g_mspy_vt[15] = {
    (void *)mspy_qi,
    (void *)mspy_addref,
    (void *)mspy_release,
    (void *)mspy_pre_alloc,
    (void *)mspy_post_alloc,
    (void *)mspy_pre_free,
    (void *)mspy_post_free,
    (void *)mspy_pre_realloc,
    (void *)mspy_post_realloc,
    (void *)mspy_pre_get_size,
    (void *)mspy_post_get_size,
    (void *)mspy_pre_did_alloc,
    (void *)mspy_post_did_alloc,
    (void *)mspy_pre_minimize,
    (void *)mspy_post_minimize,
};

int main(void) {
    HMODULE h_ws = LoadLibraryA("windows.storage.dll");
    HMODULE h_ole = LoadLibraryA("ole32.dll");
    HMODULE h_u32 = LoadLibraryA("user32.dll");
    HMODULE h_s32 = LoadLibraryA("shell32.dll");
    HMODULE h_k32 = GetModuleHandleA("kernel32.dll");
    CHECK(h_ws && h_ole && h_u32 && h_s32 && h_k32);

    pfn_status_create p_status_create =
        (pfn_status_create)GetProcAddress(h_ws, "STORAGE_CStatusProvider_CreateInstance");
    pfn_recorder_create p_recorder_create =
        (pfn_recorder_create)GetProcAddress(h_ws, "CFileOperationRecorder_CreateInstance");
    CHECK(p_status_create && p_recorder_create);

    pfn_co_init_ex p_co_init = (pfn_co_init_ex)GetProcAddress(h_ole, "CoInitializeEx");
    pfn_co_uninit p_co_uninit = (pfn_co_uninit)GetProcAddress(h_ole, "CoUninitialize");
    pfn_co_reg_class p_co_reg = (pfn_co_reg_class)GetProcAddress(h_ole, "CoRegisterClassObject");
    pfn_co_revoke_class p_co_revoke = (pfn_co_revoke_class)GetProcAddress(h_ole, "CoRevokeClassObject");
    pfn_co_reg_spy p_co_reg_spy = (pfn_co_reg_spy)GetProcAddress(h_ole, "CoRegisterMallocSpy");
    pfn_co_revoke_spy p_co_revoke_spy = (pfn_co_revoke_spy)GetProcAddress(h_ole, "CoRevokeMallocSpy");
    g_co_alloc = (pfn_co_alloc)GetProcAddress(h_ole, "CoTaskMemAlloc");
    g_co_free = (pfn_co_free)GetProcAddress(h_ole, "CoTaskMemFree");
    CHECK(p_co_init && p_co_uninit && p_co_reg && p_co_revoke &&
          p_co_reg_spy && p_co_revoke_spy && g_co_alloc && g_co_free);

    pfn_destroy_menu p_destroy_menu = (pfn_destroy_menu)GetProcAddress(h_u32, "DestroyMenu");
    pfn_is_menu p_is_menu = (pfn_is_menu)GetProcAddress(h_u32, "IsMenu");
    pfn_get_menu_count p_menu_count = (pfn_get_menu_count)GetProcAddress(h_u32, "GetMenuItemCount");
    pfn_get_menu_id p_menu_id = (pfn_get_menu_id)GetProcAddress(h_u32, "GetMenuItemID");
    pfn_get_menu_str_w p_menu_str_w = (pfn_get_menu_str_w)GetProcAddress(h_u32, "GetMenuStringW");
    CHECK(p_destroy_menu && p_is_menu && p_menu_count && p_menu_id && p_menu_str_w);

    pfn_begin_res_w p_begin_res = (pfn_begin_res_w)GetProcAddress(h_k32, "BeginUpdateResourceW");
    pfn_update_res_w p_update_res = (pfn_update_res_w)GetProcAddress(h_k32, "UpdateResourceW");
    pfn_end_res_w p_end_res = (pfn_end_res_w)GetProcAddress(h_k32, "EndUpdateResourceW");
    pfn_set_dll_dir_w p_set_dll_dir = (pfn_set_dll_dir_w)GetProcAddress(h_k32, "SetDllDirectoryW");
    CHECK(p_begin_res && p_update_res && p_end_res && p_set_dll_dir);

    HRESULT hr = p_co_init(NULL, 0u);
    CHECK(hr == S_OK || hr == S_FALSE);

    // Allocate a RW page followed by a PAGE_NOACCESS guard page, plus a mutable scratch page.
    BYTE *region = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(region + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *guard = region + GUARD_STRIDE;

    BYTE *prot_page = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(prot_page != NULL);

    // =========================================================================
    // Part 1: STORAGE_CStatusProvider_CreateInstance (IInfoBarMessage)
    // =========================================================================
    raw_infobar_status_msg ism = { &k_msg_guid, 38292u, 503u };
    void *neg = (void *)0x1;

    // Negative factory & guard-page checks.
    CHECK(p_status_create(&ism, NULL, &k_iid_infobar_msg, NULL) == E_POINTER);
    CHECK(p_status_create(&ism, NULL, &k_iid_infobar_msg, (void **)guard) == E_POINTER);
    CHECK(p_status_create(NULL, NULL, &k_iid_infobar_msg, &neg) == E_POINTER && neg == NULL);
    CHECK(p_status_create((const raw_infobar_status_msg *)guard, NULL, &k_iid_infobar_msg, &neg) == E_POINTER);
    CHECK(p_status_create(&ism, NULL, NULL, &neg) == E_POINTER && neg == NULL);
    CHECK(p_status_create(&ism, NULL, (const GUID *)guard, &neg) == E_POINTER && neg == NULL);

    raw_infobar_status_msg ism_bad_guid = { (const GUID *)guard, 38292u, 503u };
    CHECK(p_status_create(&ism_bad_guid, NULL, &k_iid_infobar_msg, &neg) == E_POINTER && neg == NULL);

    // Overlapping factory outputs rejected without corrupting inputs.
    GUID iid_ov = k_iid_infobar_msg;
    CHECK(p_status_create(&ism, NULL, &iid_ov, (void **)((BYTE *)&iid_ov + 2)) == E_INVALIDARG);
    CHECK(guid_eq(&iid_ov, &k_iid_infobar_msg));
    raw_infobar_status_msg ism_ov = ism;
    CHECK(p_status_create(&ism_ov, NULL, &k_iid_infobar_msg, (void **)((BYTE *)&ism_ov + 4)) == E_INVALIDARG);
    CHECK(ism_ov.idsMessage == 38292u);

    // Validated callbacks & AddRefs: non-executable vtable & AddRef == 0 rejected.
    uintptr_t bad_target = 0xDEAD1234u;
    void *bad_vt[5] = { &bad_target, &bad_target, &bad_target, &bad_target, &bad_target };
    com_iface bad_pct = { bad_vt };
    neg = (void *)0x1;
    CHECK(p_status_create(&ism, &bad_pct, &k_iid_infobar_msg, &neg) == E_POINTER && neg == NULL);

    mock_cmd_target cmd_zero;
    memset(&cmd_zero, 0, sizeof(cmd_zero));
    cmd_zero.vt = g_mcmd_vt;
    cmd_zero.refs = 1;
    cmd_zero.addref_zero = 1;
    neg = (void *)0x1;
    CHECK(p_status_create(&ism, &cmd_zero, &k_iid_infobar_msg, &neg) == E_INVALIDARG && neg == NULL);
    CHECK(cmd_zero.addref_count == 1u && cmd_zero.release_count == 0u && cmd_zero.refs == 1);

    // Post-callback output revalidation + rollback when pct->AddRef makes ppv read-only.
    mock_cmd_target cmd_prot;
    memset(&cmd_prot, 0, sizeof(cmd_prot));
    cmd_prot.vt = g_mcmd_vt;
    cmd_prot.refs = 1;
    cmd_prot.protect_on_addref = prot_page;
    CHECK(p_status_create(&ism, &cmd_prot, &k_iid_infobar_msg, (void **)prot_page) == E_POINTER);
    CHECK(cmd_prot.addref_count == 1u && cmd_prot.release_count == 1u && cmd_prot.refs == 1);
    CHECK(VirtualProtect(prot_page, GUARD_STRIDE, PAGE_READWRITE, &old_prot));

    // E_NOINTERFACE balances AddRef/Release on pct.
    mock_cmd_target cmd_noif;
    memset(&cmd_noif, 0, sizeof(cmd_noif));
    cmd_noif.vt = g_mcmd_vt;
    cmd_noif.refs = 1;
    CHECK(p_status_create(&ism, &cmd_noif, &k_iid_recorder, &neg) == E_NOINTERFACE && neg == NULL);
    CHECK(cmd_noif.addref_count == 1u && cmd_noif.release_count == 1u && cmd_noif.refs == 1);

    // Create live CStatusProvider with IOleCommandTarget and verify canonical IUnknown.
    mock_cmd_target cmd;
    memset(&cmd, 0, sizeof(cmd));
    cmd.vt = g_mcmd_vt;
    cmd.refs = 1;
    cmd.exec_hr = HR_ABORT;

    void *sp = NULL;
    CHECK(p_status_create(&ism, &cmd, &k_iid_infobar_msg, &sp) == S_OK && sp != NULL);
    CHECK(cmd.addref_count == 1u && cmd.refs == 2);

    // Forged aligned & +1 unaligned header copies rejected without deref.
    BYTE forged_sp[32];
    for (size_t off = 0; off <= 1u; ++off) {
        memset(forged_sp, 0, sizeof(forged_sp));
        memcpy(forged_sp + off, sp, sizeof(void *));
        void *f = (void *)(forged_sp + off);
        void *fout = (void *)0x1;
        GUID gtmp;
        int ftmp = 0;
        LPWSTR mtmp = (LPWSTR)0x1;
        HMENU htmp = (HMENU)0x1;
        CHECK(call_addref(f) == 0u);
        CHECK(call_release(f) == 0u);
        CHECK(call_qi(f, &k_iid_unknown, &fout) == E_INVALIDARG && fout == NULL);
        CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(f, &gtmp, &ftmp) == E_INVALIDARG);
        CHECK(((m_ib_get_msg)((com_iface *)sp)->vt[4])(f, &mtmp) == E_INVALIDARG && mtmp == NULL);
        CHECK(((m_ib_create_menu)((com_iface *)sp)->vt[5])(f, &htmp) == E_INVALIDARG && htmp == NULL);
        CHECK(((m_ib_handle_menu)((com_iface *)sp)->vt[6])(f, NULL, 1) == E_INVALIDARG);
    }

    // Overlapping method outputs with live header & each other rejected.
    CHECK(call_qi(sp, &k_iid_unknown, (void **)sp) == E_INVALIDARG);
    BYTE mid_ov[20];
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, (GUID *)mid_ov, (int *)(mid_ov + 8)) == E_INVALIDARG);
    CHECK(((m_ib_get_msg)((com_iface *)sp)->vt[4])(sp, (LPWSTR *)sp) == E_INVALIDARG);
    CHECK(((m_ib_create_menu)((com_iface *)sp)->vt[5])(sp, (HMENU *)sp) == E_INVALIDARG);

    void *sp_unk = NULL;
    CHECK(call_qi(sp, &k_iid_unknown, &sp_unk) == S_OK && sp_unk == sp);
    CHECK(call_release(sp_unk) == 1u);
    CHECK(call_qi(sp, &k_iid_recorder, &neg) == E_NOINTERFACE && neg == NULL);

    // GetMessageID without CLSID_InfoBarManager registered -> S_OK, unaligned writes.
    BYTE guid_raw[18];
    BYTE flags_raw[6];
    memset(guid_raw, 0xA5, sizeof(guid_raw));
    memset(flags_raw, 0x5A, sizeof(flags_raw));
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, (GUID *)(guid_raw + 1), (int *)(flags_raw + 1)) == S_OK);
    CHECK(guid_raw[0] == 0xA5 && guid_raw[17] == 0xA5);
    CHECK(flags_raw[0] == 0x5A && flags_raw[5] == 0x5A);
    GUID got_guid;
    int got_flags = -1;
    memcpy(&got_guid, guid_raw + 1, sizeof(GUID));
    memcpy(&got_flags, flags_raw + 1, sizeof(int));
    CHECK(guid_eq(&got_guid, &k_msg_guid) && got_flags == 0);

    // Guard-page checks on GetMessageID outputs.
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, NULL, &got_flags) == E_POINTER);
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, &got_guid, NULL) == E_POINTER);
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, (GUID *)guard, &got_flags) == E_POINTER);

    // Register guest IInfoBarManager for CLSID_InfoBarManager.
    mock_ibf ibf = { g_mibf_vt, 1 };
    DWORD ibf_cookie = 0;
    CHECK(p_co_reg(&k_clsid_infobar_mgr, &ibf, CLSCTX_INPROC_SERVER_V, REGCLS_MULTIPLEUSE_V, &ibf_cookie) == S_OK);

    // Disabled (S_FALSE) -> E_FAIL, buffers preserved, GUID string formatted.
    g_ibm_enabled_hr = S_FALSE;
    g_ibm_calls = 0;
    memset(&got_guid, 0xCC, sizeof(got_guid));
    got_flags = 77;
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, &got_guid, &got_flags) == E_FAIL);
    CHECK(got_flags == 77 && ((BYTE *)&got_guid)[0] == 0xCC);
    CHECK(g_ibm_calls == 1u);
    CHECK(_wcsicmp(g_ibm_last_guid, L"{7A96613C-C5CD-4B54-860F-941ED06B166C}") == 0);

    // Enabled (S_OK) -> S_OK + double re-entrant Release on separate provider.
    g_ibm_enabled_hr = S_OK;
    void *sp_re = NULL;
    CHECK(p_status_create(&ism, NULL, &k_iid_infobar_msg, &sp_re) == S_OK && sp_re);
    m_ref sp_fn_add = (m_ref)((com_iface *)sp_re)->vt[1];
    m_ref sp_fn_rel = (m_ref)((com_iface *)sp_re)->vt[2];
    m_ib_get_id sp_fn_mid = (m_ib_get_id)((com_iface *)sp_re)->vt[3];
    g_ibm_reenter_release_sp = sp_re;
    CHECK(sp_fn_mid(sp_re, &got_guid, &got_flags) == S_OK);
    CHECK(g_ibm_rel1 == 0u && g_ibm_rel2 == 0u && g_ibm_add == 0u);
    CHECK(guid_eq(&got_guid, &k_msg_guid) && got_flags == 0 && g_ibm_reenter_release_sp == NULL);
    // Stale pointer rejected via saved vtable pointers.
    CHECK(sp_fn_add(sp_re) == 0u && sp_fn_rel(sp_re) == 0u);
    CHECK(sp_fn_mid(sp_re, &got_guid, &got_flags) == E_INVALIDARG);

    // Post-callback output revalidation in GetMessageID via VirtualProtect(PAGE_READONLY).
    g_ibm_protect_page = prot_page;
    got_flags = 88;
    CHECK(((m_ib_get_id)((com_iface *)sp)->vt[3])(sp, (GUID *)prot_page, &got_flags) == E_POINTER);
    CHECK(got_flags == 88);
    CHECK(VirtualProtect(prot_page, GUARD_STRIDE, PAGE_READWRITE, &old_prot));
    CHECK(p_co_revoke(ibf_cookie) == S_OK);

    // Missing shell32 resources before installing synthetic resource PE -> honest failure.
    LPWSTR msg_out = (LPWSTR)0x1;
    CHECK(((m_ib_get_msg)((com_iface *)sp)->vt[4])(sp, &msg_out) < 0 && msg_out == NULL);
    HMENU hmenu = (HMENU)0x1;
    CHECK(((m_ib_create_menu)((com_iface *)sp)->vt[5])(sp, &hmenu) == E_FAIL && hmenu == NULL);

    // Build synthetic shell32.dll resource-only PE with real RT_STRING + RT_MENU in a temp dir.
    WCHAR tmp_root[MAX_PATH], res_dir[MAX_PATH], res_dll[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);
    swprintf(res_dir, MAX_PATH, L"%lsst182_res_%lu", tmp_root, (unsigned long)GetCurrentProcessId());
    CreateDirectoryW(res_dir, NULL);
    swprintf(res_dll, MAX_PATH, L"%ls\\shell32.dll", res_dir);

    BYTE pe[1024];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M'; pe[1] = 'Z';
    put32(pe + 60, 0x80u);
    BYTE *hdr = pe + 0x80;
    hdr[0] = 'P'; hdr[1] = 'E';
    put16(hdr + 4, 0x8664u); put16(hdr + 6, 1u);
    put16(hdr + 20, 240u); put16(hdr + 22, 0x2002u); put16(hdr + 24, 0x020bu);
    put32(hdr + 32, 512u); put32(hdr + 56, 4096u); put32(hdr + 60, 512u);
    put32(hdr + 80, 8192u); put32(hdr + 84, 512u); put32(hdr + 132, 16u);
    BYTE *sec = hdr + 264;
    memcpy(sec, ".data", 5);
    put32(sec + 8, 512u); put32(sec + 12, 4096u);
    put32(sec + 16, 512u); put32(sec + 20, 512u); put32(sec + 36, 0x40000040u);
    HANDLE fh = CreateFileW(res_dll, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written = 0;
    CHECK(fh != INVALID_HANDLE_VALUE && WriteFile(fh, pe, sizeof(pe), &written, NULL) &&
          written == sizeof(pe) && CloseHandle(fh));

    BYTE str_blk[256], menu503[256], menu504[128];
    DWORD str_sz = build_str_block(str_blk, 4u, L"StatusBarReady");
    DWORD m503_sz = build_popup_menu_template(menu503);
    DWORD m504_sz = build_flat_menu_template(menu504);

    HANDLE upd = p_begin_res(res_dll, TRUE);
    CHECK(upd != NULL);
    CHECK(p_update_res(upd, MAKEINTRESOURCEW(6), MAKEINTRESOURCEW(2394), 0x0409, str_blk, str_sz));
    CHECK(p_update_res(upd, MAKEINTRESOURCEW(4), MAKEINTRESOURCEW(503), 0x0409, menu503, m503_sz));
    CHECK(p_update_res(upd, MAKEINTRESOURCEW(4), MAKEINTRESOURCEW(504), 0x0409, menu504, m504_sz));
    CHECK(p_end_res(upd, FALSE));

    CHECK(p_set_dll_dir(res_dir));

    // Fresh provider resolves shell32.dll datafile from res_dir.
    void *sp_res = NULL;
    CHECK(p_status_create(&ism, &cmd, &k_iid_infobar_msg, &sp_res) == S_OK && sp_res);
    CHECK(((m_ib_get_msg)((com_iface *)sp_res)->vt[4])(sp_res, NULL) == E_POINTER);
    CHECK(((m_ib_get_msg)((com_iface *)sp_res)->vt[4])(sp_res, (LPWSTR *)guard) == E_POINTER);
    msg_out = NULL;
    CHECK(((m_ib_get_msg)((com_iface *)sp_res)->vt[4])(sp_res, &msg_out) == S_OK && msg_out != NULL);
    CHECK(wcscmp(msg_out, L"StatusBarReady") == 0);
    g_co_free(msg_out);

    CHECK(((m_ib_create_menu)((com_iface *)sp_res)->vt[5])(sp_res, NULL) == E_POINTER);
    CHECK(((m_ib_create_menu)((com_iface *)sp_res)->vt[5])(sp_res, (HMENU *)guard) == E_POINTER);
    hmenu = NULL;
    CHECK(((m_ib_create_menu)((com_iface *)sp_res)->vt[5])(sp_res, &hmenu) == S_OK && hmenu != NULL);
    CHECK(p_is_menu(hmenu));
    CHECK(p_menu_count(hmenu) == 2);
    CHECK(p_menu_id(hmenu, 0) == 101u && p_menu_id(hmenu, 1) == 102u);
    WCHAR mlabel[32];
    memset(mlabel, 0, sizeof(mlabel));
    CHECK(p_menu_str_w(hmenu, 0u, mlabel, 32, MF_BYPOSITION_V) > 0);
    CHECK(wcscmp(mlabel, L"ActionOne") == 0);
    CHECK(p_destroy_menu(hmenu));

    // Empty RT_STRING slot 38293 + idMenu == -1.
    raw_infobar_status_msg ism_empty = { NULL, 38293u, 0xFFFFFFFFu };
    void *sp_empty = NULL;
    CHECK(p_status_create(&ism_empty, NULL, &k_iid_infobar_msg, &sp_empty) == S_OK && sp_empty);
    msg_out = NULL;
    CHECK(((m_ib_get_msg)((com_iface *)sp_empty)->vt[4])(sp_empty, &msg_out) == S_OK && msg_out != NULL);
    CHECK(msg_out[0] == 0);
    g_co_free(msg_out);
    hmenu = (HMENU)0x1;
    CHECK(((m_ib_create_menu)((com_iface *)sp_empty)->vt[5])(sp_empty, &hmenu) == E_FAIL && hmenu == NULL);
    CHECK(((m_ib_handle_menu)((com_iface *)sp_empty)->vt[6])(sp_empty, NULL, 1) == E_FAIL);
    CHECK(((m_ib_get_id)((com_iface *)sp_empty)->vt[3])(sp_empty, &got_guid, &got_flags) == E_POINTER);
    CHECK(call_release(sp_empty) == 0u);

    // Flat menu 504 (no submenu at position 0) -> E_FAIL.
    raw_infobar_status_msg ism_flat = { &k_msg_guid, 38292u, 504u };
    void *sp_flat = NULL;
    CHECK(p_status_create(&ism_flat, NULL, &k_iid_infobar_msg, &sp_flat) == S_OK && sp_flat);
    hmenu = (HMENU)0x1;
    CHECK(((m_ib_create_menu)((com_iface *)sp_flat)->vt[5])(sp_flat, &hmenu) == E_FAIL && hmenu == NULL);
    CHECK(call_release(sp_flat) == 0u);

    // HandleMenu invokes IOleCommandTarget::Exec unlocked, tolerates double re-entrant
    // Release, and exercises unlocked final teardown re-entrancy on pct->Release.
    m_ib_handle_menu sp_fn_hm = (m_ib_handle_menu)((com_iface *)sp_res)->vt[6];
    CHECK(sp_fn_hm(sp_res, (HWND)(uintptr_t)0x1234, 101) == HR_ABORT);
    CHECK(cmd.exec_count == 1u && cmd.last_cmd_id == 101u && cmd.saw_guid && guid_eq(&cmd.last_guid, &k_msg_guid));

    cmd.reenter_release_sp = sp_res;
    cmd.teardown_sp = sp_res;
    cmd.teardown_rel_fn = sp_fn_rel;
    cmd.teardown_add_fn = sp_fn_add;
    cmd.teardown_hm_fn = sp_fn_hm;
    CHECK(sp_fn_hm(sp_res, NULL, 102) == HR_ABORT);
    CHECK(cmd.exec_count == 2u && cmd.last_cmd_id == 102u && cmd.reenter_release_sp == NULL);
    CHECK(cmd.reenter_rel1 == 0u && cmd.reenter_rel2 == 0u &&
          cmd.reenter_add == 0u && cmd.reenter_mid_hr == E_INVALIDARG);
    CHECK(cmd.teardown_ran == 1u && cmd.teardown_rel_ret == 0u &&
          cmd.teardown_add_ret == 0u && cmd.teardown_hm_hr == E_INVALIDARG);

    CHECK(call_release(sp) == 0u);
    CHECK(cmd.refs == 1);

    CHECK(p_set_dll_dir(NULL));
    CHECK(DeleteFileW(res_dll));
    CHECK(RemoveDirectoryW(res_dir));

    // =========================================================================
    // Part 2: CFileOperationRecorder_CreateInstance
    // =========================================================================
    BYTE folder_a[32], folder_b[32], child_1[32], child_2[32], child_3[32];
    size_t folder_a_len = make_pidl_buf(folder_a, "DirAlpha");
    size_t folder_b_len = make_pidl_buf(folder_b, "DirBeta");
    size_t child_1_len = make_pidl_buf(child_1, "One.txt");
    size_t child_2_len = make_pidl_buf(child_2, "Two.txt");
    size_t child_3_len = make_pidl_buf(child_3, "Three.txt");
    BYTE bad_pidl[4] = { 1, 0, 0, 0 }; // cb == 1 invalid

    // Negative factory, guard-page, and overlap checks.
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, NULL) == E_POINTER);
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, (void **)guard) == E_POINTER);
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, NULL, &neg) == E_POINTER && neg == NULL);
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, (const GUID *)guard, &neg) == E_POINTER && neg == NULL);
    CHECK(p_recorder_create(NULL, RECORDER_COPY, &k_iid_fops, &neg) == E_INVALIDARG && neg == NULL);
    CHECK(p_recorder_create(guard, RECORDER_COPY, &k_iid_fops, &neg) == E_POINTER && neg == NULL);
    CHECK(p_recorder_create(bad_pidl, RECORDER_COPY, &k_iid_fops, &neg) == E_INVALIDARG && neg == NULL);
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_infobar_msg, &neg) == E_NOINTERFACE && neg == NULL);

    GUID rec_iid_ov = k_iid_fops;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &rec_iid_ov, (void **)((BYTE *)&rec_iid_ov + 4)) == E_INVALIDARG);
    CHECK(guid_eq(&rec_iid_ov, &k_iid_fops));
    BYTE pidl_ov[32];
    memcpy(pidl_ov, folder_a, folder_a_len);
    CHECK(p_recorder_create(pidl_ov, RECORDER_COPY, &k_iid_fops, (void **)pidl_ov) == E_INVALIDARG);
    CHECK(memcmp(pidl_ov, folder_a, folder_a_len) == 0);

    // Create recorder for Copy | Rename | New and verify dual-interface canonical IUnknown.
    void *sink = NULL;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY | RECORDER_RENAME | RECORDER_NEW, &k_iid_fops, &sink) == S_OK);
    CHECK(sink != NULL);

    void *rec = NULL;
    CHECK(call_qi(sink, &k_iid_recorder, &rec) == S_OK && rec != NULL && rec != sink);
    void *unk1 = NULL, *unk2 = NULL;
    CHECK(call_qi(sink, &k_iid_unknown, &unk1) == S_OK);
    CHECK(call_qi(rec, &k_iid_unknown, &unk2) == S_OK);
    CHECK(unk1 == sink && unk2 == sink);
    CHECK(call_release(unk1) == 3u);
    CHECK(call_release(unk2) == 2u);
    CHECK(call_addref(rec) == 3u);
    CHECK(call_release(rec) == 2u);

    // Save vtable methods for slot-aware cross-interface & forged/stale checks.
    m_qi sink_fn_qi = (m_qi)((com_iface *)sink)->vt[0];
    m_ref sink_fn_add = (m_ref)((com_iface *)sink)->vt[1];
    m_ref sink_fn_rel = (m_ref)((com_iface *)sink)->vt[2];
    m_fops_0 sink_fn_start = (m_fops_0)((com_iface *)sink)->vt[3];
    m_fops_post_mc sink_fn_copy = (m_fops_post_mc)((com_iface *)sink)->vt[10];
    m_qi rec_fn_qi = (m_qi)((com_iface *)rec)->vt[0];
    m_ref rec_fn_add = (m_ref)((com_iface *)rec)->vt[1];
    m_ref rec_fn_rel = (m_ref)((com_iface *)rec)->vt[2];
    m_rec_get_results rec_fn_get = (m_rec_get_results)((com_iface *)rec)->vt[3];

    // Cross-interface slot confusion rejected.
    UINT cnt = 99u;
    void **arr = (void **)0x1;
    void *slot_out = (void *)0x1;
    CHECK(sink_fn_add(rec) == 0u);
    CHECK(sink_fn_rel(rec) == 0u);
    CHECK(sink_fn_qi(rec, &k_iid_fops, &slot_out) == E_INVALIDARG && slot_out == NULL);
    CHECK(sink_fn_start(rec) == E_INVALIDARG);
    CHECK(sink_fn_copy(rec, 0u, NULL, NULL, NULL, S_OK, NULL) == E_INVALIDARG);
    slot_out = (void *)0x1;
    CHECK(rec_fn_add(sink) == 0u);
    CHECK(rec_fn_rel(sink) == 0u);
    CHECK(rec_fn_qi(sink, &k_iid_recorder, &slot_out) == E_INVALIDARG && slot_out == NULL);
    CHECK(rec_fn_get(sink, &cnt, &arr) == E_INVALIDARG);

    // Forged aligned & +1 unaligned dual headers rejected without deref.
    BYTE forged_rec[40];
    for (size_t off = 0; off <= 1u; ++off) {
        memset(forged_rec, 0, sizeof(forged_rec));
        memcpy(forged_rec + off, sink, 2u * sizeof(void *));
        void *fs = (void *)(forged_rec + off);
        void *fr = (void *)(forged_rec + off + sizeof(void *));
        CHECK(sink_fn_add(fs) == 0u && sink_fn_rel(fs) == 0u);
        CHECK(sink_fn_start(fs) == E_INVALIDARG);
        CHECK(rec_fn_add(fr) == 0u && rec_fn_rel(fr) == 0u);
        CHECK(rec_fn_get(fr, &cnt, &arr) == E_INVALIDARG);
    }

    // GetResults before any eligible op -> E_UNEXPECTED; bad/overlapping out ptrs rejected.
    BYTE res_ov[12];
    CHECK(rec_fn_get(rec, NULL, &arr) == E_POINTER);
    CHECK(rec_fn_get(rec, &cnt, NULL) == E_POINTER);
    CHECK(rec_fn_get(rec, (UINT *)guard, &arr) == E_POINTER);
    CHECK(rec_fn_get(rec, &cnt, (void ***)guard) == E_POINTER);
    CHECK(rec_fn_get(rec, (UINT *)res_ov, (void ***)(res_ov + 2)) == E_INVALIDARG);
    CHECK(rec_fn_get(rec, (UINT *)sink, &arr) == E_INVALIDARG);
    CHECK(rec_fn_get(rec, &cnt, (void ***)rec) == E_INVALIDARG);
    CHECK(rec_fn_get(rec, &cnt, &arr) == HR_UNEXPECTED);

    // Non-recording IFileOperationProgressSink methods return S_OK.
    CHECK(sink_fn_start(sink) == S_OK);
    CHECK(((m_fops_1)((com_iface *)sink)->vt[4])(sink, S_OK) == S_OK);
    CHECK(((m_fops_3)((com_iface *)sink)->vt[5])(sink, 0u, NULL, L"n") == S_OK);
    CHECK(((m_fops_4)((com_iface *)sink)->vt[7])(sink, 0u, NULL, NULL, L"n") == S_OK);
    CHECK(((m_fops_4)((com_iface *)sink)->vt[9])(sink, 0u, NULL, NULL, L"n") == S_OK);
    CHECK(((m_fops_2)((com_iface *)sink)->vt[11])(sink, 0u, NULL) == S_OK);
    CHECK(((m_fops_post_del)((com_iface *)sink)->vt[12])(sink, 0u, NULL, S_OK, NULL) == S_OK);
    CHECK(((m_fops_3)((com_iface *)sink)->vt[13])(sink, 0u, NULL, L"n") == S_OK);
    CHECK(((m_fops_2u)((com_iface *)sink)->vt[15])(sink, 10u, 5u) == S_OK);
    CHECK(((m_fops_0)((com_iface *)sink)->vt[16])(sink) == S_OK);
    CHECK(((m_fops_0)((com_iface *)sink)->vt[17])(sink) == S_OK);
    CHECK(((m_fops_0)((com_iface *)sink)->vt[18])(sink) == S_OK);

    // Prepare mock IShellItems.
    mock_shell_item item1 = { g_msi_vt, 1, folder_a, folder_a_len, child_1, child_1_len, S_OK, S_OK, rec, E_FAIL, 0, NULL, 99u, 99u };
    mock_shell_item item2 = { g_msi_vt, 1, folder_a, folder_a_len, child_2, child_2_len, S_OK, S_OK, NULL, S_OK, 0, NULL, 99u, 99u };
    mock_shell_item item_other = { g_msi_vt, 1, folder_b, folder_b_len, child_3, child_3_len, S_OK, S_OK, NULL, S_OK, 0, NULL, 99u, 99u };
    mock_shell_item item3 = { g_msi_vt, 1, folder_a, folder_a_len, child_3, child_3_len, S_OK, S_OK, NULL, S_OK, 0, NULL, 99u, 99u };
    mock_shell_item item_bad = { g_msi_vt, 1, folder_a, folder_a_len, child_1, child_1_len, HR_ACCESSDENIED, S_OK, NULL, S_OK, 0, NULL, 99u, 99u };

    // Filtered out: Move flag not enabled, failed hrCopy, NULL item -> still E_UNEXPECTED.
    CHECK(((m_fops_post_mc)((com_iface *)sink)->vt[8])(sink, 0u, NULL, NULL, NULL, S_OK, &item2) == S_OK);
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, E_FAIL, &item2) == S_OK);
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, S_OK, NULL) == S_OK);
    CHECK(rec_fn_get(rec, &cnt, &arr) == HR_UNEXPECTED);

    // Matching PostCopyItem (with re-entrant GetResults), non-matching parent, PostRenameItem, PostNewItem.
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, S_OK, &item1) == S_OK);
    CHECK(item1.reenter_hr == S_OK && item1.refs == 1);
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, S_OK, &item_other) == S_OK);
    CHECK(((m_fops_post_ren)((com_iface *)sink)->vt[6])(sink, 0u, NULL, NULL, S_OK, &item2) == S_OK);
    CHECK(((m_fops_post_new)((com_iface *)sink)->vt[14])(sink, 0u, NULL, NULL, NULL, 0u, S_OK, &item3) == S_OK);

    // Unaligned GetResults output check + verify 3 recorded child PIDLs in order.
    BYTE cnt_raw[6], arr_raw[10];
    memset(cnt_raw, 0x33, sizeof(cnt_raw));
    memset(arr_raw, 0x44, sizeof(arr_raw));
    CHECK(rec_fn_get(rec, (UINT *)(cnt_raw + 1), (void ***)(arr_raw + 1)) == S_OK);
    CHECK(cnt_raw[0] == 0x33 && cnt_raw[5] == 0x33);
    CHECK(arr_raw[0] == 0x44 && arr_raw[9] == 0x44);
    memcpy(&cnt, cnt_raw + 1, sizeof(UINT));
    memcpy(&arr, arr_raw + 1, sizeof(void **));
    CHECK(cnt == 3u && arr != NULL);
    CHECK(memcmp(arr[0], child_1, child_1_len) == 0);
    CHECK(memcmp(arr[1], child_2, child_2_len) == 0);
    CHECK(memcmp(arr[2], child_3, child_3_len) == 0);
    g_co_free(arr[0]);
    g_co_free(arr[1]);
    g_co_free(arr[2]);
    g_co_free(arr);

    // Second GetResults returns S_OK with count == 0 (ownership drained).
    cnt = 77u;
    arr = NULL;
    CHECK(rec_fn_get(rec, &cnt, &arr) == S_OK);
    CHECK(cnt == 0u && arr != NULL);
    g_co_free(arr);

    // Private PIDL ownership (aliased child == parent) + IMallocSpy OOM & revalidation rollback.
    mock_shell_item item_alias = { g_msi_vt, 1, folder_a, folder_a_len, NULL, 0u, S_OK, S_OK, NULL, S_OK, 1, NULL, 99u, 99u };
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, S_OK, &item_alias) == S_OK);
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, S_OK, &item2) == S_OK);

    mock_malloc_spy spy;
    memset(&spy, 0, sizeof(spy));
    spy.vt = g_mspy_vt;
    spy.refs = 1;
    CHECK(p_co_reg_spy(&spy) == S_OK);

    // Simulate OOM on 2nd alloc (1st child PIDL copy) -> E_OUTOFMEMORY + rollback.
    spy.alloc_seq = 0u;
    spy.fail_on_seq = 2u;
    cnt = 55u;
    CHECK(rec_fn_get(rec, &cnt, &arr) == E_OUTOFMEMORY && cnt == 55u);

    // Make pppidl page read-only on 3rd alloc -> E_POINTER + rollback (zero leaked blocks).
    spy.alloc_seq = 0u;
    spy.fail_on_seq = 0u;
    spy.protect_on_seq = 3u;
    spy.protect_page = prot_page;
    CHECK(rec_fn_get(rec, &cnt, (void ***)prot_page) == E_POINTER);
    CHECK(VirtualProtect(prot_page, GUARD_STRIDE, PAGE_READWRITE, &old_prot));

    // Retry succeeds with both rolled-back items intact; CoRevokeMallocSpy proves zero leaks.
    spy.protect_on_seq = 0u;
    CHECK(rec_fn_get(rec, &cnt, (void ***)prot_page) == S_OK);
    memcpy(&arr, prot_page, sizeof(arr));
    CHECK(cnt == 2u && arr != NULL);
    CHECK(memcmp(arr[0], folder_a, folder_a_len) == 0);
    CHECK(memcmp(arr[1], child_2, child_2_len) == 0);
    g_co_free(arr[0]);
    g_co_free(arr[1]);
    g_co_free(arr);
    CHECK(p_co_revoke_spy() == S_OK);

    // Latched error propagation on QI(IParentAndItem) failure.
    CHECK(sink_fn_copy(sink, 0u, NULL, NULL, NULL, S_OK, &item_bad) == S_OK);
    CHECK(rec_fn_get(rec, &cnt, &arr) == HR_ACCESSDENIED);

    CHECK(call_release(rec) == 1u);
    CHECK(call_release(sink) == 0u);
    // Stale recorder pointers rejected via saved vtable pointers.
    CHECK(sink_fn_add(sink) == 0u && sink_fn_rel(sink) == 0u && sink_fn_start(sink) == E_INVALIDARG);
    CHECK(rec_fn_add(rec) == 0u && rec_fn_rel(rec) == 0u && rec_fn_get(rec, &cnt, &arr) == E_INVALIDARG);

    // Malformed child PIDL on matching parent latches E_INVALIDARG.
    void *sink_mc = NULL, *rec_mc = NULL;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, &sink_mc) == S_OK && sink_mc);
    CHECK(call_qi(sink_mc, &k_iid_recorder, &rec_mc) == S_OK && rec_mc);
    mock_shell_item item_bad_child = { g_msi_vt, 1, folder_a, folder_a_len, bad_pidl, sizeof(bad_pidl), S_OK, S_OK, NULL, S_OK, 0, NULL, 99u, 99u };
    CHECK(sink_fn_copy(sink_mc, 0u, NULL, NULL, NULL, S_OK, &item_bad_child) == S_OK);
    CHECK(rec_fn_get(rec_mc, &cnt, &arr) == E_INVALIDARG);
    CHECK(call_release(rec_mc) == 1u);
    CHECK(call_release(sink_mc) == 0u);

    // Non-executable psi_item vtable latches E_POINTER without jumping.
    void *sink_cb = NULL, *rec_cb = NULL;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, &sink_cb) == S_OK && sink_cb);
    CHECK(call_qi(sink_cb, &k_iid_recorder, &rec_cb) == S_OK && rec_cb);
    CHECK(sink_fn_copy(sink_cb, 0u, NULL, NULL, NULL, S_OK, &bad_pct) == S_OK);
    CHECK(rec_fn_get(rec_cb, &cnt, &arr) == E_POINTER);
    CHECK(call_release(rec_cb) == 1u);
    CHECK(call_release(sink_cb) == 0u);

    // Double re-entrant Release inside GetParentAndItem does not eat method Arc pin.
    void *sink_re = NULL;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, &sink_re) == S_OK && sink_re);
    mock_shell_item item_re = { g_msi_vt, 1, folder_a, folder_a_len, child_1, child_1_len, S_OK, S_OK, NULL, S_OK, 0, sink_re, 99u, 99u };
    CHECK(sink_fn_copy(sink_re, 0u, NULL, NULL, NULL, S_OK, &item_re) == S_OK);
    CHECK(item_re.reenter_rel1 == 0u && item_re.reenter_rel2 == 0u);
    CHECK(sink_fn_add(sink_re) == 0u && sink_fn_start(sink_re) == E_INVALIDARG);

    // Per-recorder PIDL byte budget latches E_OUTOFMEMORY cleanly.
    BYTE *big_pidl = (BYTE *)calloc(1u, 60004u);
    CHECK(big_pidl != NULL);
    put16(big_pidl, 60002u);
    memset(big_pidl + 2, 0x5A, 60000u);
    put16(big_pidl + 60002u, 0u);
    void *sink_bud = NULL, *rec_bud = NULL;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, &sink_bud) == S_OK && sink_bud);
    CHECK(call_qi(sink_bud, &k_iid_recorder, &rec_bud) == S_OK && rec_bud);
    mock_shell_item item_big = { g_msi_vt, 1, folder_a, folder_a_len, big_pidl, 60004u, S_OK, S_OK, NULL, S_OK, 0, NULL, 99u, 99u };
    for (UINT i = 0; i < 72u; ++i) {
        CHECK(sink_fn_copy(sink_bud, 0u, NULL, NULL, NULL, S_OK, &item_big) == S_OK);
    }
    CHECK(rec_fn_get(rec_bud, &cnt, &arr) == E_OUTOFMEMORY);
    CHECK(call_release(rec_bud) == 1u);
    CHECK(call_release(sink_bud) == 0u);
    free(big_pidl);

    // Unclaimed recorded child PIDL freed on final Release.
    void *sink2 = NULL;
    CHECK(p_recorder_create(folder_a, RECORDER_COPY, &k_iid_fops, &sink2) == S_OK && sink2);
    CHECK(sink_fn_copy(sink2, 0u, NULL, NULL, NULL, S_OK, &item2) == S_OK);
    CHECK(call_release(sink2) == 0u);

    CHECK(VirtualFree(prot_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    p_co_uninit();
    puts("PASS zero_status182");
    return 0;
}
