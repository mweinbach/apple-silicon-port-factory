// Dynamic Win64 guest test for verified historical XP SP3 / Server 2003 SP2
// shdocvw.dll ordinal-only (-noname) exports backed by shdocvw/ie107.rs:
//   #139 OpenPidlOrderStream       (XP 0x0b6829, WS2003 0x038fed)
//   #162 CDDEAuto_Navigate         (XP 0x044abb/0x0ba179, WS2003 0x0631ea/0x041deb)
//   #185 FireEvent_Quit            (XP 0x07958a, WS2003 0x042b57)
//   #187 SHDGetPageLocation        (XP 0x057b30, WS2003 0x0746dd)
//   #192 SHGetHistoryPIDL          (XP 0x01fe5c, WS2003 0x03560d)
//   #200 SHGetViewStream           (XP 0x0b7749, WS2003 0x0bdec1)
//   #203 NavToUrlUsingIEA          (XP 0x0b70c6, WS2003 0x0bd907)
//   #204 NavToUrlUsingIEW          (XP 0x0b6fe7, WS2003 0x0bd828)
//   #208 SearchForElementInHead    (XP 0x0b7ce9, WS2003 0x0be461)
//   #209 JITCoCreateInstance       (XP 0x0b7e74, WS2003 0x0be5ec)
//   #211 ClearAutoSuggestForForms  (XP 0x07cc71, WS2003 0x090aa4)
//   #212 GetLinkInfo               (XP 0x0b82ad, WS2003 0x047123)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_OK            ((HRESULT)0x00000000L)
#define HR_FALSE         ((HRESULT)0x00000001L)
#define HR_NOINTERFACE   ((HRESULT)0x80004002L)
#define HR_POINTER       ((HRESULT)0x80004003L)
#define HR_FAIL          ((HRESULT)0x80004005L)
#define HR_ACCESSDENIED  ((HRESULT)0x80070005L)
#define HR_OUTOFMEMORY   ((HRESULT)0x8007000EL)
#define HR_INVALIDARG    ((HRESULT)0x80070057L)

#define STGM_READ        0x00000000u
#define STGM_WRITE       0x00000001u
#define STGM_READWRITE   0x00000002u

#define CLSCTX_INPROC    0x00000001u
#define CLSCTX_LOCAL     0x00000004u
#define REGCLS_MULTI     0x00000001u

#define WM_IEDDE_DISPATCH 0x0705u
#define DISPID_QUIT       0x0067
#define DISPID_ONQUIT     0x00FD
#define VT_EMPTY_VAL      0u
#define VT_I4_VAL         3u
#define VT_BSTR_VAL       8u
#define VT_BOOL_VAL       11u

#define STICKY_CACHE_ENTRY_FLAG 0x00000004u
#define PST_KEY_CU        0u
#define PST_CF_NONE_VAL   2u

typedef struct {
    uint16_t vt;
    uint16_t wReserved1;
    uint16_t wReserved2;
    uint16_t wReserved3;
    uint64_t data0;
    uint64_t data1;
} RAW_VARIANT;
_Static_assert(sizeof(RAW_VARIANT) == 24, "Win64 VARIANT size");

typedef struct {
    RAW_VARIANT *rgvarg;
    int32_t     *rgdispidNamedArgs;
    uint32_t     cArgs;
    uint32_t     cNamedArgs;
} RAW_DISPPARAMS;
_Static_assert(sizeof(RAW_DISPPARAMS) == 24, "Win64 DISPPARAMS size");

typedef struct {
    void    *pUnk;
    uint32_t dwCookie;
    uint32_t pad;
} RAW_CONNECTDATA;
_Static_assert(sizeof(RAW_CONNECTDATA) == 16, "Win64 CONNECTDATA size");

typedef struct {
    LPWSTR  pszUrl;
    size_t  reserved;
} DDE_NAV_PARAMS;

typedef struct {
    uint32_t cbSize;
    uint32_t pad0;
    LPWSTR   szDisplayName;
} PST_TYPEINFO_RAW;
_Static_assert(sizeof(PST_TYPEINFO_RAW) == 16, "Win64 PST_TYPEINFO size");

typedef struct {
    uint32_t cbSize;
    uint32_t dwPromptFlags;
    HWND     hwndApp;
    LPCWSTR  szPrompt;
} PST_PROMPTINFO_RAW;
_Static_assert(sizeof(PST_PROMPTINFO_RAW) == 24, "Win64 PST_PROMPTINFO size");

// Function pointer typedefs for the 12 shdocvw ordinals under test.
typedef void   *(WINAPI *open_pidl_order_stream_fn)(const void *, const void *, LPCSTR, DWORD);
typedef HRESULT (WINAPI *cdde_auto_navigate_fn)(LPCWSTR, HWND *, DWORD);
typedef void    (WINAPI *fire_event_quit_fn)(void *);
typedef HRESULT (WINAPI *shd_get_page_location_fn)(HWND, UINT, LPWSTR, UINT, void **);
typedef HRESULT (WINAPI *sh_get_history_pidl_fn)(void **);
typedef void   *(WINAPI *sh_get_view_stream_fn)(const void *, DWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *nav_to_url_a_fn)(LPCSTR, DWORD);
typedef HRESULT (WINAPI *nav_to_url_w_fn)(LPCWSTR, DWORD);
typedef HRESULT (WINAPI *search_head_fn)(void *, LPCWSTR, LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *jit_cocreate_fn)(const GUID *, void *, DWORD, const GUID *, void **, HWND, DWORD);
typedef HRESULT (WINAPI *clear_autosuggest_fn)(DWORD);
typedef HRESULT (WINAPI *get_link_info_fn)(void *, const void *, BOOL *, BOOL *);

// Supporting Win32/COM/WinINet/PStore typedefs.
typedef BOOL    (WINAPI *set_offline_fn)(BOOL);
typedef BOOL    (WINAPI *is_offline_fn)(void);
typedef void   *(WINAPI *il_create_from_path_w_fn)(LPCWSTR);
typedef void    (WINAPI *il_free_fn)(void *);
typedef UINT    (WINAPI *il_get_size_fn)(const void *);
typedef LONG    (WINAPI *reg_create_key_ex_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *reg_open_key_ex_w_fn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *reg_set_value_ex_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *reg_delete_value_w_fn)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *reg_close_key_fn)(HKEY);
typedef DWORD   (WINAPI *sh_delete_key_w_fn)(HKEY, LPCWSTR);
typedef HRESULT (WINAPI *co_register_class_fn)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *co_revoke_class_fn)(DWORD);
typedef void    (WINAPI *co_task_mem_free_fn)(void *);
typedef LPWSTR  (WINAPI *sys_alloc_string_fn)(LPCWSTR);
typedef void    (WINAPI *sys_free_string_fn)(LPWSTR);
typedef HRESULT (WINAPI *pstore_create_fn)(void **, const GUID *, void *, DWORD);
typedef BOOL    (WINAPI *create_cache_entry_a_fn)(LPCSTR, DWORD, LPCSTR, LPSTR, DWORD);
typedef BOOL    (WINAPI *commit_cache_entry_a_fn)(LPCSTR, LPCSTR, FILETIME, FILETIME, DWORD, BYTE *, DWORD, LPCSTR, LPCSTR);
typedef BOOL    (WINAPI *delete_cache_entry_a_fn)(LPCSTR);

static const GUID G_IUNKNOWN = { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_ICLASSFACTORY = { 0x00000001, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IDISPATCH = { 0x00020400, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IEXPDISPSUPPORT = { 0x0d7d1d00, 0x6fc0, 0x11d0, { 0xa9, 0x74, 0x00, 0xc0, 0x4f, 0xd7, 0x05, 0xa2 } };
static const GUID G_DIID_WB_EVENTS = { 0xeab22ac2, 0x30c1, 0x11cf, { 0xa7, 0xeb, 0x00, 0x00, 0xc0, 0x5b, 0xae, 0x0b } };
static const GUID G_DIID_WB_EVENTS2 = { 0x34a715a0, 0x6587, 0x11d0, { 0x92, 0x4a, 0x00, 0x20, 0xaf, 0xc7, 0xac, 0x4d } };
static const GUID G_CLSID_IE = { 0x0002df01, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IID_IWEBBROWSER2 = { 0xd30c1661, 0xcdaf, 0x11d0, { 0x8a, 0x3e, 0x00, 0xc0, 0x4f, 0xc9, 0xe2, 0x6e } };
static const GUID G_IID_IHTML_ELEMENT = { 0x3050f1ff, 0x98b5, 0x11cf, { 0xbb, 0x82, 0x00, 0xaa, 0x00, 0xbd, 0xce, 0x0b } };
static const GUID G_IID_IHTML_BODY = { 0x3050f1d8, 0x98b5, 0x11cf, { 0xbb, 0x82, 0x00, 0xaa, 0x00, 0xbd, 0xce, 0x0b } };
static const GUID G_TEST_LINK_IID = { 0x55556666, 0x7777, 0x4888, { 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01 } };
static const GUID G_TEST_JIT_CLSID = { 0x77778888, 0x9999, 0x4aaa, { 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x02, 0x03 } };
static const GUID G_INTELLIFORMS = { 0xe161255a, 0x37c3, 0x11d2, { 0xbc, 0xaa, 0x00, 0xc0, 0x4f, 0xd9, 0x29, 0xdb } };

static const BYTE CLSID_INTERNET_BYTES[16] = {
    0x80, 0x53, 0x1c, 0x87, 0xa0, 0x42, 0x69, 0x10,
    0xa2, 0xea, 0x08, 0x00, 0x2b, 0x30, 0x30, 0x9d
};

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static size_t build_url_pidl_wide(BYTE *buf, size_t cap, LPCWSTR url) {
    size_t len = wcslen(url) + 1;
    size_t cb1 = 8 + len * 2;
    size_t total = 0x14 + cb1 + 2;
    if (total > cap) return 0;
    WORD cb0 = 0x0014;
    WORD cb1_w = (WORD)cb1;
    WORD term = 0;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    memcpy(buf + 0x14, &cb1_w, 2);
    buf[0x16] = 0x61;
    buf[0x17] = 0x80;
    memset(buf + 0x18, 0, 4);
    memcpy(buf + 0x1c, url, len * 2);
    memcpy(buf + 0x14 + cb1, &term, 2);
    return total;
}

// Minimal IStream vtable helper (Read=3, Write=4, Release=2).
typedef HRESULT (WINAPI *istm_read_fn)(void *, void *, ULONG, ULONG *);
typedef HRESULT (WINAPI *istm_write_fn)(void *, const void *, ULONG, ULONG *);
typedef ULONG   (WINAPI *iunk_release_fn)(void *);

static HRESULT istm_write(void *stm, const void *buf, ULONG cb, ULONG *written) {
    void **vt = *(void ***)stm;
    return ((istm_write_fn)vt[4])(stm, buf, cb, written);
}

static HRESULT istm_read(void *stm, void *buf, ULONG cb, ULONG *read_n) {
    void **vt = *(void ***)stm;
    return ((istm_read_fn)vt[3])(stm, buf, cb, read_n);
}

static ULONG com_release_raw(void *obj) {
    void **vt = *(void ***)obj;
    return ((iunk_release_fn)vt[2])(obj);
}

typedef LRESULT (WINAPI *def_wnd_proc_w_fn)(HWND, UINT, WPARAM, LPARAM);
typedef ATOM    (WINAPI *register_class_w_fn)(const WNDCLASSW *);
typedef BOOL    (WINAPI *unregister_class_w_fn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *create_window_ex_w_fn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *destroy_window_fn)(HWND);

static def_wnd_proc_w_fn g_def_wnd_proc_w = NULL;

// ---------------------------------------------------------------------------
// Guest WndProc for #162 CDDEAuto_Navigate
// ---------------------------------------------------------------------------
static int g_dde_get_count = 0;
static int g_dde_nav_count = 0;
static int g_dde_url_ok = 0;

static LRESULT CALLBACK guest_dde_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_IEDDE_DISPATCH) {
        if (wp == 2) {
            g_dde_get_count++;
            LPWSTR *out_bstr = (LPWSTR *)(uintptr_t)lp;
            if (out_bstr != NULL) *out_bstr = NULL;
            return HR_OK;
        }
        if (wp == 1) {
            g_dde_nav_count++;
            const DDE_NAV_PARAMS *p = (const DDE_NAV_PARAMS *)(uintptr_t)lp;
            if (p != NULL && p->pszUrl != NULL && wcscmp(p->pszUrl, L"https://ie107.guest/dde") == 0) {
                g_dde_url_ok = 1;
            }
            return HR_OK;
        }
    }
    return g_def_wnd_proc_w ? g_def_wnd_proc_w(hwnd, msg, wp, lp) : 0;
}

// ---------------------------------------------------------------------------
// Guest mock COM objects for #185 FireEvent_Quit
// ---------------------------------------------------------------------------
static int g_onquit_hits = 0;
static int g_quit_hits = 0;
static int g_quit_cancel_ok = 0;

typedef struct { void **vtbl; } SIMPLE_COM;

static ULONG WINAPI static_addref(void *self) { (void)self; return 2; }
static ULONG WINAPI static_release(void *self) { (void)self; return 1; }
static HRESULT WINAPI static_notimpl(void *self) { (void)self; return HR_FAIL; }

static HRESULT WINAPI sink_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN) || guid_eq(riid, &G_IDISPATCH) ||
        guid_eq(riid, &G_DIID_WB_EVENTS) || guid_eq(riid, &G_DIID_WB_EVENTS2)) {
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI sink_invoke(
    void *self, int32_t dispid, const GUID *riid, DWORD lcid, WORD flags,
    RAW_DISPPARAMS *dp, void *res, void *excep, UINT *arg_err
) {
    (void)self; (void)riid; (void)lcid; (void)flags; (void)res; (void)excep; (void)arg_err;
    if (dispid == DISPID_ONQUIT) {
        g_onquit_hits++;
        return HR_OK;
    }
    if (dispid == DISPID_QUIT) {
        g_quit_hits++;
        if (dp != NULL && dp->cArgs == 1 && dp->rgvarg != NULL &&
            dp->rgvarg[0].vt == VT_BOOL_VAL && dp->rgvarg[0].data0 == 0) {
            g_quit_cancel_ok = 1;
        }
        return HR_OK;
    }
    return HR_FAIL;
}

static void *g_sink_vtbl[7] = {
    (void *)sink_qi, (void *)static_addref, (void *)static_release,
    (void *)static_notimpl, (void *)static_notimpl, (void *)static_notimpl,
    (void *)sink_invoke
};
static SIMPLE_COM g_sink_obj = { g_sink_vtbl };

typedef struct {
    void **vtbl;
    int delivered;
} MOCK_ENUM_CONN;

static HRESULT WINAPI enum_conn_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN)) { *ppv = self; return HR_OK; }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI enum_conn_next(void *self, ULONG c, RAW_CONNECTDATA *out, ULONG *fetched) {
    MOCK_ENUM_CONN *e = (MOCK_ENUM_CONN *)self;
    if (c == 0 || e->delivered) {
        if (fetched) *fetched = 0;
        return HR_FALSE;
    }
    e->delivered = 1;
    out[0].pUnk = &g_sink_obj;
    out[0].dwCookie = 1;
    out[0].pad = 0;
    if (fetched) *fetched = 1;
    return HR_OK;
}

static void *g_enum_conn_vtbl[7] = {
    (void *)enum_conn_qi, (void *)static_addref, (void *)static_release,
    (void *)enum_conn_next, (void *)static_notimpl, (void *)static_notimpl, (void *)static_notimpl
};

typedef struct {
    void **vtbl;
    const GUID *iid;
    MOCK_ENUM_CONN enumerator;
} MOCK_CP;

static HRESULT WINAPI cp_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN)) { *ppv = self; return HR_OK; }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI cp_get_iid(void *self, GUID *out) {
    MOCK_CP *cp = (MOCK_CP *)self;
    *out = *cp->iid;
    return HR_OK;
}

static HRESULT WINAPI cp_enum(void *self, void **pp_enum) {
    MOCK_CP *cp = (MOCK_CP *)self;
    cp->enumerator.vtbl = g_enum_conn_vtbl;
    cp->enumerator.delivered = 0;
    *pp_enum = &cp->enumerator;
    return HR_OK;
}

static void *g_cp_vtbl[8] = {
    (void *)cp_qi, (void *)static_addref, (void *)static_release,
    (void *)cp_get_iid, (void *)static_notimpl, (void *)static_notimpl,
    (void *)static_notimpl, (void *)cp_enum
};

static MOCK_CP g_cp1 = { g_cp_vtbl, &G_DIID_WB_EVENTS, { g_enum_conn_vtbl, 0 } };
static MOCK_CP g_cp2 = { g_cp_vtbl, &G_DIID_WB_EVENTS2, { g_enum_conn_vtbl, 0 } };

static HRESULT WINAPI eds_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN) || guid_eq(riid, &G_IEXPDISPSUPPORT)) {
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI eds_find_cp(void *self, const GUID *riid, void **pp_cp) {
    (void)self;
    if (guid_eq(riid, &G_DIID_WB_EVENTS)) { *pp_cp = &g_cp1; return HR_OK; }
    if (guid_eq(riid, &G_DIID_WB_EVENTS2)) { *pp_cp = &g_cp2; return HR_OK; }
    *pp_cp = NULL;
    return HR_NOINTERFACE;
}

static void *g_eds_vtbl[4] = {
    (void *)eds_qi, (void *)static_addref, (void *)static_release, (void *)eds_find_cp
};
static SIMPLE_COM g_eds_obj = { g_eds_vtbl };

// ---------------------------------------------------------------------------
// Guest mock IWebBrowser2 + IClassFactory for #203/#204 and #209
// ---------------------------------------------------------------------------
static int g_wb2_nav_w_ok = 0;
static int g_wb2_nav_a_ok = 0;
static int g_wb2_vis_hits = 0;

static HRESULT WINAPI wb2_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN) || guid_eq(riid, &G_IID_IWEBBROWSER2)) {
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI wb2_put_visible(void *self, int16_t vis) {
    (void)self;
    if (vis != 0) g_wb2_vis_hits++;
    return HR_OK;
}

static HRESULT WINAPI wb2_navigate2(
    void *self, const RAW_VARIANT *url, const RAW_VARIANT *flags,
    const RAW_VARIANT *frame, const RAW_VARIANT *post, const RAW_VARIANT *headers
) {
    (void)self; (void)flags; (void)frame; (void)post; (void)headers;
    if (url != NULL && url->vt == VT_BSTR_VAL && url->data0 != 0) {
        LPCWSTR s = (LPCWSTR)(uintptr_t)url->data0;
        if (wcscmp(s, L"https://ie107.guest/w") == 0) { g_wb2_nav_w_ok = 1; return HR_OK; }
        if (wcscmp(s, L"https://ie107.guest/a") == 0) { g_wb2_nav_a_ok = 1; return HR_OK; }
    }
    return HR_FAIL;
}

static void *g_wb2_vtbl[53];
static SIMPLE_COM g_wb2_obj = { g_wb2_vtbl };

static HRESULT WINAPI cf_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN) || guid_eq(riid, &G_ICLASSFACTORY)) {
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI cf_create(void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (outer != NULL) return HR_FAIL;
    return wb2_qi(&g_wb2_obj, riid, ppv);
}

static HRESULT WINAPI cf_lock(void *self, BOOL lock) { (void)self; (void)lock; return HR_OK; }

static void *g_cf_vtbl[5] = {
    (void *)cf_qi, (void *)static_addref, (void *)static_release,
    (void *)cf_create, (void *)cf_lock
};
static SIMPLE_COM g_cf_obj = { g_cf_vtbl };

// ---------------------------------------------------------------------------
// Guest mock DOM objects for #208 SearchForElementInHead
// ---------------------------------------------------------------------------
static sys_alloc_string_fn g_sys_alloc = NULL;

typedef struct {
    void **vtbl;
    int is_body;
    int is_target;
    LPCWSTR rel_val;
} MOCK_HTML_ELEM;

static HRESULT WINAPI html_elem_qi(void *self, const GUID *riid, void **ppv) {
    MOCK_HTML_ELEM *e = (MOCK_HTML_ELEM *)self;
    if (guid_eq(riid, &G_IUNKNOWN) || guid_eq(riid, &G_IID_IHTML_ELEMENT)) {
        *ppv = self;
        return HR_OK;
    }
    if (e->is_body && guid_eq(riid, &G_IID_IHTML_BODY)) {
        *ppv = self;
        return HR_OK;
    }
    if (e->is_target && guid_eq(riid, &G_TEST_LINK_IID)) {
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI html_elem_get_attr(void *self, LPWSTR attr, LONG flags, RAW_VARIANT *out) {
    MOCK_HTML_ELEM *e = (MOCK_HTML_ELEM *)self;
    (void)flags;
    memset(out, 0, sizeof(*out));
    if (attr != NULL && _wcsicmp(attr, L"rel") == 0 && e->rel_val != NULL) {
        out->vt = VT_BSTR_VAL;
        out->data0 = (uint64_t)(uintptr_t)g_sys_alloc(e->rel_val);
        return HR_OK;
    }
    out->vt = VT_EMPTY_VAL;
    return HR_OK;
}

static void *g_html_elem_vtbl[9] = {
    (void *)html_elem_qi, (void *)static_addref, (void *)static_release,
    (void *)static_notimpl, (void *)static_notimpl, (void *)static_notimpl,
    (void *)static_notimpl, (void *)static_notimpl, (void *)html_elem_get_attr
};

static MOCK_HTML_ELEM g_dom_elems[4] = {
    { g_html_elem_vtbl, 0, 1, L"stylesheet" },
    { g_html_elem_vtbl, 0, 1, L"shortcut icon" },
    { g_html_elem_vtbl, 1, 0, L"" },
    { g_html_elem_vtbl, 0, 1, L"after-body" },
};

static HRESULT WINAPI coll_qi(void *self, const GUID *riid, void **ppv) {
    if (guid_eq(riid, &G_IUNKNOWN) || guid_eq(riid, &G_IDISPATCH)) { *ppv = self; return HR_OK; }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static HRESULT WINAPI coll_get_len(void *self, LONG *out) {
    (void)self;
    *out = 4;
    return HR_OK;
}

static HRESULT WINAPI coll_item(void *self, RAW_VARIANT name, RAW_VARIANT index, void **out) {
    (void)self; (void)index;
    if (name.vt != VT_I4_VAL) return HR_INVALIDARG;
    uint32_t idx = (uint32_t)name.data0;
    if (idx >= 4) return HR_FAIL;
    *out = &g_dom_elems[idx];
    return HR_OK;
}

static void *g_coll_vtbl[12] = {
    (void *)coll_qi, (void *)static_addref, (void *)static_release,
    (void *)static_notimpl, (void *)static_notimpl, (void *)static_notimpl,
    (void *)static_notimpl, (void *)static_notimpl, (void *)static_notimpl,
    (void *)coll_get_len, (void *)static_notimpl, (void *)coll_item
};
static SIMPLE_COM g_coll_obj = { g_coll_vtbl };

static HRESULT WINAPI doc_get_all(void *self, void **out) {
    (void)self;
    *out = &g_coll_obj;
    return HR_OK;
}

static void *g_doc_vtbl[9] = {
    (void *)coll_qi, (void *)static_addref, (void *)static_release,
    (void *)static_notimpl, (void *)static_notimpl, (void *)static_notimpl,
    (void *)static_notimpl, (void *)static_notimpl, (void *)doc_get_all
};
static SIMPLE_COM g_doc_obj = { g_doc_vtbl };

// ---------------------------------------------------------------------------
// IPStore raw vtable helpers for #211 ClearAutoSuggestForForms
// ---------------------------------------------------------------------------
typedef HRESULT (WINAPI *ps_create_type_fn)(void *, DWORD, const GUID *, const PST_TYPEINFO_RAW *, DWORD);
typedef HRESULT (WINAPI *ps_create_sub_fn)(void *, DWORD, const GUID *, const GUID *, const PST_TYPEINFO_RAW *, void *, DWORD);
typedef HRESULT (WINAPI *ps_read_item_fn)(void *, DWORD, const GUID *, const GUID *, LPCWSTR, DWORD *, BYTE **, const PST_PROMPTINFO_RAW *, DWORD);
typedef HRESULT (WINAPI *ps_write_item_fn)(void *, DWORD, const GUID *, const GUID *, LPCWSTR, DWORD, const BYTE *, const PST_PROMPTINFO_RAW *, DWORD, DWORD);

int main(void) {
    for (int i = 0; i < 53; i++) g_wb2_vtbl[i] = (void *)static_notimpl;
    g_wb2_vtbl[0] = (void *)wb2_qi;
    g_wb2_vtbl[1] = (void *)static_addref;
    g_wb2_vtbl[2] = (void *)static_release;
    g_wb2_vtbl[41] = (void *)wb2_put_visible;
    g_wb2_vtbl[52] = (void *)wb2_navigate2;

    HMODULE shdocvw = LoadLibraryA("shdocvw.dll");
    HMODULE shell32 = LoadLibraryA("shell32.dll");
    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE oleaut32 = LoadLibraryA("oleaut32.dll");
    HMODULE pstorec = LoadLibraryA("pstorec.dll");
    HMODULE wininet = LoadLibraryA("wininet.dll");
    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(shdocvw && shell32 && advapi32 && shlwapi && ole32 && oleaut32 && pstorec && wininet && user32);

    open_pidl_order_stream_fn p_open_order   = (open_pidl_order_stream_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)139);
    cdde_auto_navigate_fn     p_dde_nav      = (cdde_auto_navigate_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)162);
    fire_event_quit_fn        p_fire_quit    = (fire_event_quit_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)185);
    shd_get_page_location_fn  p_page_loc     = (shd_get_page_location_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)187);
    sh_get_history_pidl_fn    p_hist_pidl    = (sh_get_history_pidl_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)192);
    sh_get_view_stream_fn     p_view_stm     = (sh_get_view_stream_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)200);
    nav_to_url_a_fn           p_nav_a        = (nav_to_url_a_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)203);
    nav_to_url_w_fn           p_nav_w        = (nav_to_url_w_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)204);
    search_head_fn            p_search_head  = (search_head_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)208);
    jit_cocreate_fn           p_jit_create   = (jit_cocreate_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)209);
    clear_autosuggest_fn      p_clear_forms  = (clear_autosuggest_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)211);
    get_link_info_fn          p_link_info    = (get_link_info_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)212);

    CHECK(p_open_order && p_dde_nav && p_fire_quit && p_page_loc);
    CHECK(p_hist_pidl && p_view_stm && p_nav_a && p_nav_w);
    CHECK(p_search_head && p_jit_create && p_clear_forms && p_link_info);

    // All 12 exports must be ordinal-only (-noname), matching Wine 12 shdocvw.spec.
    CHECK(GetProcAddress(shdocvw, "OpenPidlOrderStream") == NULL);
    CHECK(GetProcAddress(shdocvw, "CDDEAuto_Navigate") == NULL);
    CHECK(GetProcAddress(shdocvw, "FireEvent_Quit") == NULL);
    CHECK(GetProcAddress(shdocvw, "SHDGetPageLocation") == NULL);
    CHECK(GetProcAddress(shdocvw, "SHGetHistoryPIDL") == NULL);
    CHECK(GetProcAddress(shdocvw, "SHGetViewStream") == NULL);
    CHECK(GetProcAddress(shdocvw, "NavToUrlUsingIEA") == NULL);
    CHECK(GetProcAddress(shdocvw, "NavToUrlUsingIEW") == NULL);
    CHECK(GetProcAddress(shdocvw, "SearchForElementInHead") == NULL);
    CHECK(GetProcAddress(shdocvw, "JITCoCreateInstance") == NULL);
    CHECK(GetProcAddress(shdocvw, "ClearAutoSuggestForForms") == NULL);
    CHECK(GetProcAddress(shdocvw, "GetLinkInfo") == NULL);

    set_offline_fn p_set_offline = (set_offline_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)107);
    is_offline_fn  p_is_offline  = (is_offline_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)174);
    il_create_from_path_w_fn p_il_create = (il_create_from_path_w_fn)(void *)GetProcAddress(shell32, "ILCreateFromPathW");
    il_free_fn               p_il_free   = (il_free_fn)(void *)GetProcAddress(shell32, "ILFree");
    il_get_size_fn           p_il_size   = (il_get_size_fn)(void *)GetProcAddress(shell32, "ILGetSize");
    reg_create_key_ex_w_fn   p_reg_create = (reg_create_key_ex_w_fn)(void *)GetProcAddress(advapi32, "RegCreateKeyExW");
    reg_open_key_ex_w_fn     p_reg_open   = (reg_open_key_ex_w_fn)(void *)GetProcAddress(advapi32, "RegOpenKeyExW");
    reg_set_value_ex_w_fn    p_reg_set    = (reg_set_value_ex_w_fn)(void *)GetProcAddress(advapi32, "RegSetValueExW");
    reg_delete_value_w_fn    p_reg_delval = (reg_delete_value_w_fn)(void *)GetProcAddress(advapi32, "RegDeleteValueW");
    reg_close_key_fn         p_reg_close  = (reg_close_key_fn)(void *)GetProcAddress(advapi32, "RegCloseKey");
    sh_delete_key_w_fn       p_sh_delkey  = (sh_delete_key_w_fn)(void *)GetProcAddress(shlwapi, "SHDeleteKeyW");
    co_register_class_fn     p_co_reg     = (co_register_class_fn)(void *)GetProcAddress(ole32, "CoRegisterClassObject");
    co_revoke_class_fn       p_co_rev     = (co_revoke_class_fn)(void *)GetProcAddress(ole32, "CoRevokeClassObject");
    co_task_mem_free_fn      p_cotaskfree = (co_task_mem_free_fn)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    g_sys_alloc                           = (sys_alloc_string_fn)(void *)GetProcAddress(oleaut32, "SysAllocString");
    sys_free_string_fn       p_sys_free   = (sys_free_string_fn)(void *)GetProcAddress(oleaut32, "SysFreeString");
    pstore_create_fn         p_pstore_new = (pstore_create_fn)(void *)GetProcAddress(pstorec, "PStoreCreateInstance");
    create_cache_entry_a_fn  p_cache_new  = (create_cache_entry_a_fn)(void *)GetProcAddress(wininet, "CreateUrlCacheEntryA");
    commit_cache_entry_a_fn  p_cache_put  = (commit_cache_entry_a_fn)(void *)GetProcAddress(wininet, "CommitUrlCacheEntryA");
    delete_cache_entry_a_fn  p_cache_del  = (delete_cache_entry_a_fn)(void *)GetProcAddress(wininet, "DeleteUrlCacheEntryA");
    g_def_wnd_proc_w                      = (def_wnd_proc_w_fn)(void *)GetProcAddress(user32, "DefWindowProcW");
    register_class_w_fn      p_reg_class  = (register_class_w_fn)(void *)GetProcAddress(user32, "RegisterClassW");
    unregister_class_w_fn    p_unreg_cls  = (unregister_class_w_fn)(void *)GetProcAddress(user32, "UnregisterClassW");
    create_window_ex_w_fn    p_create_wnd = (create_window_ex_w_fn)(void *)GetProcAddress(user32, "CreateWindowExW");
    destroy_window_fn        p_destroy_w  = (destroy_window_fn)(void *)GetProcAddress(user32, "DestroyWindow");

    CHECK(p_set_offline && p_is_offline && p_il_create && p_il_free && p_il_size);
    CHECK(p_reg_create && p_reg_open && p_reg_set && p_reg_delval && p_reg_close && p_sh_delkey);
    CHECK(p_co_reg && p_co_rev && p_cotaskfree && g_sys_alloc && p_sys_free && p_pstore_new);
    CHECK(p_cache_new && p_cache_put && p_cache_del);
    CHECK(g_def_wnd_proc_w && p_reg_class && p_unreg_cls && p_create_wnd && p_destroy_w);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    // -----------------------------------------------------------------------
    // 1. #139 OpenPidlOrderStream
    // -----------------------------------------------------------------------
    CHECK(p_open_order((const void *)(uintptr_t)0x12345, NULL, "\\MenuOrder\\Bad", STGM_READ) == NULL);
    CHECK(p_open_order(NULL, NULL, (LPCSTR)(uintptr_t)0x1234, STGM_READ) == NULL);

    WCHAR temp_root[MAX_PATH], seed[MAX_PATH], ord_dir[MAX_PATH], ord_sub[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, temp_root) > 0);
    CHECK(GetTempFileNameW(temp_root, L"i10", 0, seed) != 0);
    CHECK(DeleteFileW(seed));
    wcscpy(ord_dir, seed);
    wcscat(ord_dir, L"_d");
    CHECK(CreateDirectoryW(ord_dir, NULL));
    wcscpy(ord_sub, ord_dir);
    wcscat(ord_sub, L"\\Sub");
    CHECK(CreateDirectoryW(ord_sub, NULL));

    void *pidl_ord_root = p_il_create(ord_dir);
    void *pidl_ord_sub  = p_il_create(ord_sub);
    CHECK(pidl_ord_root && pidl_ord_sub);

    CHECK(p_open_order(pidl_ord_root, pidl_ord_sub, "\\MenuOrder\\Ie107Guest", STGM_READ) == NULL);
    void *stm = p_open_order(pidl_ord_root, pidl_ord_sub, "\\MenuOrder\\Ie107Guest", STGM_WRITE);
    CHECK(stm != NULL);
    ULONG n_io = 0;
    CHECK(istm_write(stm, "IE107-GUEST-ORD", 15, &n_io) == HR_OK && n_io == 15);
    com_release_raw(stm);

    stm = p_open_order(pidl_ord_root, pidl_ord_sub, "\\MenuOrder\\Ie107Guest", STGM_READ);
    CHECK(stm != NULL);
    char ord_buf[32] = {0};
    n_io = 0;
    CHECK(istm_read(stm, ord_buf, 15, &n_io) == HR_OK && n_io == 15);
    CHECK(memcmp(ord_buf, "IE107-GUEST-ORD", 15) == 0);
    com_release_raw(stm);

    p_il_free(pidl_ord_root);
    p_il_free(pidl_ord_sub);
    RemoveDirectoryW(ord_sub);
    RemoveDirectoryW(ord_dir);
    p_sh_delkey(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MenuOrder\\Ie107Guest");

    // -----------------------------------------------------------------------
    // 2. #162 CDDEAuto_Navigate
    // -----------------------------------------------------------------------
    HWND h_nav = NULL;
    CHECK(p_dde_nav(L"https://ie107.guest/dde", NULL, 0) == HR_INVALIDARG);
    CHECK(p_dde_nav(L"https://ie107.guest/dde", (HWND *)ro_page, 0) == HR_INVALIDARG);
    CHECK(p_dde_nav(NULL, &h_nav, 0) == HR_OUTOFMEMORY);
    CHECK(p_dde_nav((LPCWSTR)(uintptr_t)0x1234, &h_nav, 0) == HR_INVALIDARG);
    h_nav = NULL;
    CHECK(p_dde_nav(L"https://ie107.guest/dde", &h_nav, 1) == HR_FAIL);

    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = guest_dde_wndproc;
    wc.lpszClassName = L"Ie107GuestDdeWnd";
    p_reg_class(&wc);
    HWND w_dde = p_create_wnd(
        0, L"Ie107GuestDdeWnd", L"DDE", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        0, 0, 120, 80, NULL, NULL, NULL, NULL
    );
    CHECK(w_dde != NULL);

    BYTE unaligned_hwnd[16];
    memset(unaligned_hwnd, 0x5A, sizeof(unaligned_hwnd));
    memcpy(unaligned_hwnd + 1, &w_dde, sizeof(HWND));
    CHECK(p_dde_nav(L"https://ie107.guest/dde", (HWND *)(unaligned_hwnd + 1), 0) == HR_OK);
    CHECK(g_dde_get_count == 1 && g_dde_nav_count == 1 && g_dde_url_ok == 1);
    p_destroy_w(w_dde);
    p_unreg_cls(L"Ie107GuestDdeWnd", NULL);

    // -----------------------------------------------------------------------
    // 3. #185 FireEvent_Quit
    // -----------------------------------------------------------------------
    p_fire_quit(NULL);
    p_fire_quit((void *)(uintptr_t)0x1234);
    p_fire_quit(&g_eds_obj);
    CHECK(g_onquit_hits == 1 && g_quit_hits == 1 && g_quit_cancel_ok == 1);

    // -----------------------------------------------------------------------
    // 4. #187 SHDGetPageLocation & #192 SHGetHistoryPIDL
    // -----------------------------------------------------------------------
    void *out_pidl = NULL;
    WCHAR loc_buf[260];
    CHECK(p_page_loc(NULL, 0, NULL, 0, NULL) == HR_INVALIDARG);
    CHECK(p_page_loc(NULL, 0, NULL, 0, (void **)ro_page) == HR_INVALIDARG);
    CHECK(p_page_loc(NULL, 0, loc_buf, 0, &out_pidl) == HR_INVALIDARG);

    HKEY hk_main = NULL;
    CHECK(p_reg_create(HKEY_CURRENT_USER, L"Software\\Microsoft\\Internet Explorer\\Main", 0, NULL, 0, KEY_SET_VALUE, NULL, &hk_main, NULL) == ERROR_SUCCESS);
    const WCHAR chan_url[] = L"https://ie107.guest/chan";
    CHECK(p_reg_set(hk_main, L"ChannelsURL", 0, REG_SZ, (const BYTE *)chan_url, (DWORD)sizeof(chan_url)) == ERROR_SUCCESS);
    p_reg_close(hk_main);

    CHECK(p_page_loc(NULL, 3, loc_buf, 260, &out_pidl) == HR_OK);
    CHECK(out_pidl != NULL && wcscmp(loc_buf, chan_url) == 0);
    p_il_free(out_pidl);

    if (p_reg_open(HKEY_CURRENT_USER, L"Software\\Microsoft\\Internet Explorer\\Main", 0, KEY_SET_VALUE, &hk_main) == ERROR_SUCCESS) {
        p_reg_delval(hk_main, L"ChannelsURL");
        p_reg_close(hk_main);
    }

    CHECK(p_hist_pidl(NULL) == HR_INVALIDARG);
    CHECK(p_hist_pidl((void **)ro_page) == HR_INVALIDARG);
    void *hist_pidl = NULL;
    CHECK(p_hist_pidl(&hist_pidl) == HR_OK);
    CHECK(hist_pidl != NULL && p_il_size(hist_pidl) >= 2);
    p_il_free(hist_pidl);

    // -----------------------------------------------------------------------
    // 5. #200 SHGetViewStream
    // -----------------------------------------------------------------------
    BYTE bag_pidl[256];
    CHECK(build_url_pidl_wide(bag_pidl, sizeof(bag_pidl), L"https://ie107.guest/bag") > 0);
    const WCHAR mru_key[] = L"Software\\Microsoft\\Windows\\ShellNoRoam\\Ie107GuestMru";
    const WCHAR bags_key[] = L"Ie107GuestBags";
    CHECK(p_view_stm(NULL, STGM_READ, L"View", mru_key, bags_key) == NULL);
    CHECK(p_view_stm(bag_pidl, STGM_READ, L"View", mru_key, bags_key) == NULL);

    stm = p_view_stm(bag_pidl, STGM_READWRITE, L"View", mru_key, bags_key);
    CHECK(stm != NULL);
    n_io = 0;
    CHECK(istm_write(stm, "IE107-VIEW-BAG", 14, &n_io) == HR_OK && n_io == 14);
    com_release_raw(stm);

    stm = p_view_stm(bag_pidl, STGM_READ, L"View", mru_key, bags_key);
    CHECK(stm != NULL);
    char view_buf[32] = {0};
    n_io = 0;
    CHECK(istm_read(stm, view_buf, 14, &n_io) == HR_OK && n_io == 14);
    CHECK(memcmp(view_buf, "IE107-VIEW-BAG", 14) == 0);
    com_release_raw(stm);

    p_sh_delkey(HKEY_CURRENT_USER, mru_key);
    p_sh_delkey(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Ie107GuestBags");

    // -----------------------------------------------------------------------
    // 6. #203 NavToUrlUsingIEA & #204 NavToUrlUsingIEW
    // -----------------------------------------------------------------------
    CHECK(p_nav_w(NULL, 1) == HR_INVALIDARG);
    CHECK(p_nav_w((LPCWSTR)(uintptr_t)0x1234, 1) == HR_INVALIDARG);
    CHECK(p_nav_a(NULL, 1) == HR_INVALIDARG);
    CHECK(p_nav_a((LPCSTR)(uintptr_t)0x1234, 1) == HR_INVALIDARG);
    // IEFrame provides a local IWebBrowser2 before the guest registers its override.
    CHECK(p_nav_w(L"about:blank", 1) == HR_OK);
    CHECK(g_wb2_vis_hits == 0);

    DWORD ie_cookie = 0;
    CHECK(p_co_reg(&G_CLSID_IE, &g_cf_obj, CLSCTX_LOCAL, REGCLS_MULTI, &ie_cookie) == HR_OK);
    CHECK(p_nav_w(L"https://ie107.guest/w", 1) == HR_OK);
    CHECK(p_nav_a("https://ie107.guest/a", 1) == HR_OK);
    CHECK(g_wb2_nav_w_ok == 1 && g_wb2_nav_a_ok == 1 && g_wb2_vis_hits == 2);
    p_co_rev(ie_cookie);

    // -----------------------------------------------------------------------
    // 7. #208 SearchForElementInHead
    // -----------------------------------------------------------------------
    void *found_el = NULL;
    CHECK(p_search_head(&g_doc_obj, L"rel", L"SHORTCUT ICON", &G_TEST_LINK_IID, NULL) == HR_POINTER);
    CHECK(p_search_head(&g_doc_obj, L"rel", L"SHORTCUT ICON", &G_TEST_LINK_IID, (void **)ro_page) == HR_POINTER);
    CHECK(p_search_head(NULL, L"rel", L"SHORTCUT ICON", &G_TEST_LINK_IID, &found_el) == HR_INVALIDARG);
    CHECK(p_search_head(&g_doc_obj, L"rel", L"SHORTCUT ICON", &G_TEST_LINK_IID, &found_el) == HR_OK);
    CHECK(found_el == &g_dom_elems[1]);

    found_el = (void *)(uintptr_t)0xdead;
    CHECK(p_search_head(&g_doc_obj, L"rel", L"after-body", &G_TEST_LINK_IID, &found_el) == HR_FAIL);
    CHECK(found_el == NULL);

    // -----------------------------------------------------------------------
    // 8. #209 JITCoCreateInstance
    // -----------------------------------------------------------------------
    void *jit_out = NULL;
    CHECK(p_jit_create(&G_TEST_JIT_CLSID, NULL, CLSCTX_INPROC, &G_IID_IWEBBROWSER2, NULL, NULL, 0) == HR_POINTER);
    CHECK(p_jit_create(&G_TEST_JIT_CLSID, NULL, CLSCTX_INPROC, &G_IID_IWEBBROWSER2, (void **)ro_page, NULL, 0) == HR_POINTER);
    CHECK(p_jit_create(NULL, NULL, CLSCTX_INPROC, &G_IID_IWEBBROWSER2, &jit_out, NULL, 0) == HR_INVALIDARG);
    CHECK(p_jit_create(&G_TEST_JIT_CLSID, NULL, CLSCTX_INPROC, &G_IID_IWEBBROWSER2, &jit_out, NULL, 1) == HR_ACCESSDENIED);

    DWORD jit_cookie = 0;
    CHECK(p_co_reg(&G_TEST_JIT_CLSID, &g_cf_obj, CLSCTX_INPROC, REGCLS_MULTI, &jit_cookie) == HR_OK);
    CHECK(p_jit_create(&G_TEST_JIT_CLSID, NULL, CLSCTX_INPROC, &G_IID_IWEBBROWSER2, &jit_out, NULL, 0) == HR_OK);
    CHECK(jit_out == &g_wb2_obj);
    p_co_rev(jit_cookie);

    // -----------------------------------------------------------------------
    // 9. #211 ClearAutoSuggestForForms
    // -----------------------------------------------------------------------
    CHECK(p_clear_forms(3) == HR_INVALIDARG);

    void *ps = NULL;
    CHECK(p_pstore_new(&ps, NULL, NULL, 0) == HR_OK && ps != NULL);
    void **ps_vt = *(void ***)ps;
    WCHAR ps_disp[] = L"Internet Explorer";
    PST_TYPEINFO_RAW ti = { sizeof(PST_TYPEINFO_RAW), 0, ps_disp };
    PST_PROMPTINFO_RAW pi = { sizeof(PST_PROMPTINFO_RAW), 0, NULL, NULL };
    ((ps_create_type_fn)ps_vt[6])(ps, PST_KEY_CU, &G_INTELLIFORMS, &ti, 0);
    ((ps_create_sub_fn)ps_vt[9])(ps, PST_KEY_CU, &G_INTELLIFORMS, &G_INTELLIFORMS, &ti, NULL, 0);

    BYTE wick_form[24] = { 'W','I','C','K', 0x18,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,0,0,0,0,0 };
    BYTE wick_pwd[24]  = { 'W','I','C','K', 0x18,0,0,0, 0,0,0,0, 0,0,0,0, 1,0,0,0,0,0,0,0 };
    CHECK(((ps_write_item_fn)ps_vt[18])(ps, PST_KEY_CU, &G_INTELLIFORMS, &G_INTELLIFORMS,
        L"g107form:StringIndex", 24, wick_form, &pi, PST_CF_NONE_VAL, 0) == HR_OK);
    CHECK(((ps_write_item_fn)ps_vt[18])(ps, PST_KEY_CU, &G_INTELLIFORMS, &G_INTELLIFORMS,
        L"g107pwd:StringIndex", 24, wick_pwd, &pi, PST_CF_NONE_VAL, 0) == HR_OK);

    HKEY hk_if = NULL;
    CHECK(p_reg_create(HKEY_CURRENT_USER, L"Software\\Microsoft\\Internet Explorer\\IntelliForms", 0, NULL, 0, KEY_SET_VALUE, NULL, &hk_if, NULL) == ERROR_SUCCESS);
    p_reg_close(hk_if);

    // dwClear=1 removes forms only; password survives.
    CHECK(p_clear_forms(1) == HR_OK);
    DWORD cb_read = 0;
    BYTE *pb_read = NULL;
    CHECK(((ps_read_item_fn)ps_vt[17])(ps, PST_KEY_CU, &G_INTELLIFORMS, &G_INTELLIFORMS,
        L"g107form:StringIndex", &cb_read, &pb_read, &pi, 0) < 0);
    CHECK(((ps_read_item_fn)ps_vt[17])(ps, PST_KEY_CU, &G_INTELLIFORMS, &G_INTELLIFORMS,
        L"g107pwd:StringIndex", &cb_read, &pb_read, &pi, 0) == HR_OK && pb_read != NULL);
    p_cotaskfree(pb_read);

    // dwClear=2 removes password and IntelliForms registry key.
    CHECK(p_clear_forms(2) == HR_OK);
    CHECK(((ps_read_item_fn)ps_vt[17])(ps, PST_KEY_CU, &G_INTELLIFORMS, &G_INTELLIFORMS,
        L"g107pwd:StringIndex", &cb_read, &pb_read, &pi, 0) < 0);
    CHECK(p_reg_open(HKEY_CURRENT_USER, L"Software\\Microsoft\\Internet Explorer\\IntelliForms", 0, KEY_READ, &hk_if) != ERROR_SUCCESS);
    CHECK(p_clear_forms(0) == HR_OK);
    com_release_raw(ps);

    // -----------------------------------------------------------------------
    // 10. #212 GetLinkInfo
    // -----------------------------------------------------------------------
    BOOL prev_off = p_is_offline();
    BOOL avail = FALSE, sticky = TRUE;
    CHECK(p_link_info(NULL, NULL, &avail, &sticky) == HR_INVALIDARG);
    CHECK(avail == TRUE && sticky == FALSE);
    CHECK(p_link_info(NULL, bag_pidl, (BOOL *)ro_page, &sticky) == HR_INVALIDARG);

    BYTE uncached_pidl[256], sticky_pidl[256];
    CHECK(build_url_pidl_wide(uncached_pidl, sizeof(uncached_pidl), L"http://ie107.guest/uncached") > 0);
    CHECK(build_url_pidl_wide(sticky_pidl, sizeof(sticky_pidl), L"http://ie107.guest/sticky") > 0);

    p_set_offline(FALSE);
    CHECK(p_link_info(NULL, uncached_pidl, &avail, &sticky) == HR_OK);
    CHECK(avail == TRUE && sticky == FALSE);

    p_set_offline(TRUE);
    CHECK(p_link_info(NULL, uncached_pidl, &avail, &sticky) == HR_OK);
    CHECK(avail == FALSE && sticky == FALSE);

    char cache_path[MAX_PATH] = {0};
    CHECK(p_cache_new("http://ie107.guest/sticky", 4, "htm", cache_path, 0));
    FILETIME zft = { 0, 0 };
    CHECK(p_cache_put("http://ie107.guest/sticky", cache_path, zft, zft, STICKY_CACHE_ENTRY_FLAG, NULL, 0, "htm", NULL));

    BYTE unaligned_out[16];
    memset(unaligned_out, 0xA5, sizeof(unaligned_out));
    CHECK(p_link_info(NULL, sticky_pidl, (BOOL *)(unaligned_out + 1), (BOOL *)(unaligned_out + 7)) == HR_OK);
    memcpy(&avail, unaligned_out + 1, sizeof(BOOL));
    memcpy(&sticky, unaligned_out + 7, sizeof(BOOL));
    CHECK(avail == TRUE && sticky == TRUE);

    p_cache_del("http://ie107.guest/sticky");
    p_set_offline(prev_off);
    VirtualFree(ro_page, 0, MEM_RELEASE);

    puts("PASS zero_ie107");
    return 0;
}
