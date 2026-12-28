// Dynamic Win64 guest test for shdocvw.dll #152, #194, #195, #196, #197
// (CShellUIHelper_CreateInstance2, IECleanUpAutomationObject,
//  IEOnFirstBrowserCreation, IEDDE_WindowDestroyed, IEDDE_NewWindow).
//
// Exercises:
//   - Ordinal-only (-noname) resolution in Wine 12 shdocvw.spec (all 5 ordinals
//     present; named exports and "#NNN" strings absent)
//   - Verified Win64 retail ABIs from Windows 10 x64 ieframe.dll:
//       * #195 IEOnFirstBrowserCreation(IUnknown *punk) -> void (RVA 0x082bc4)
//       * #194 IECleanUpAutomationObject(void) -> void (RVA 0x19f074)
//       * #197 IEDDE_NewWindow(HWND hwnd) -> BOOL (RVA 0x0c0c60)
//       * #196 IEDDE_WindowDestroyed(HWND hwnd) -> BOOL (RVA 0x215568)
//       * #152 CShellUIHelper_CreateInstance2(void **ppv, REFIID riid,
//              IUnknown *pSite, IDispatch *pExternalDisp) -> HRESULT (RVA 0x16fbf0)
//   - Genuine guest browser automation producers and consumers via existing
//     ole32 COM (CoGetClassObject / CoCreateInstance) and user32 DDEML
//     (DdeInitializeW / DdeConnect / DdeClientTransaction / DdeGetData)
//   - Unaligned (+1) checked memory, 0x4000 PAGE_NOACCESS guard boundaries,
//     and live guest COM vtable callback revalidation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                 0x4000u
#define GET(lib, type, name)        type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_S_OK                      ((HRESULT)0x00000000L)
#define G_S_FALSE                   ((HRESULT)0x00000001L)
#define G_E_NOTIMPL                 ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE             ((HRESULT)0x80004002L)
#define G_E_POINTER                 ((HRESULT)0x80004003L)
#define G_E_FAIL                    ((HRESULT)0x80004005L)
#define G_E_INVALIDARG              ((HRESULT)0x80070057L)
#define G_CLASS_E_NOAGGREGATION     ((HRESULT)0x80040110L)
#define G_DISP_E_MEMBERNOTFOUND     ((HRESULT)0x80020003L)
#define G_DISP_E_UNKNOWNNAME        ((HRESULT)0x80020006L)

#define G_CLSCTX_LOCAL_SERVER       0x00000004u
#define G_APPCMD_CLIENTONLY         0x00000010u
#define G_CP_WINUNICODE             1200
#define G_CF_TEXT                   1u
#define G_XTYP_REQUEST              0x20B0u
#define G_XTYP_EXECUTE              0x4050u
#define G_XTYP_POKE                 0x4090u
#define G_WM_IEDDE_DISPATCH         0x0705u
#define G_WM_IEDDE_DELAYED_EXECUTE  0x070Bu
#define G_PM_REMOVE                 0x0001u
#define G_SW_MINIMIZE               6
#define G_EXT_DISPID_OFFSET         0x68
#define G_VT_I2                     2u

typedef struct {
    WORD      vt;
    WORD      wReserved1;
    WORD      wReserved2;
    WORD      wReserved3;
    uint64_t  data0;
    uint64_t  data1;
} G_VARIANT;

_Static_assert(sizeof(G_VARIANT) == 24, "G_VARIANT size");

typedef struct {
    G_VARIANT *rgvarg;
    int32_t   *rgdispidNamedArgs;
    UINT       cArgs;
    UINT       cNamedArgs;
} G_DISPPARAMS;

_Static_assert(sizeof(G_DISPPARAMS) == 24, "G_DISPPARAMS size");

typedef struct {
    LPCWSTR pszUrl;
    DWORD   reserved;
} G_DDE_NAV_PARAMS;

/* Export typedefs for shdocvw.dll #152, #194, #195, #196, #197 */
typedef HRESULT (WINAPI *fn_CShellUIHelper_CreateInstance2)(
    void **ppv, const GUID *riid, void *pSite, void *pExternalDisp
);
typedef void    (WINAPI *fn_IECleanUpAutomationObject)(void);
typedef void    (WINAPI *fn_IEOnFirstBrowserCreation)(void *punk);
typedef BOOL    (WINAPI *fn_IEDDE_WindowDestroyed)(HWND hwnd);
typedef BOOL    (WINAPI *fn_IEDDE_NewWindow)(HWND hwnd);

/* COM & OLEAUT typedefs */
typedef HRESULT (WINAPI *fn_CoGetClassObject)(
    const GUID *rclsid, DWORD dwClsContext, void *pvReserved, const GUID *riid, void **ppv
);
typedef HRESULT (WINAPI *fn_CoCreateInstance)(
    const GUID *rclsid, void *pUnkOuter, DWORD dwClsContext, const GUID *riid, void **ppv
);
typedef WCHAR * (WINAPI *fn_SysAllocString)(const WCHAR *psz);
typedef void    (WINAPI *fn_SysFreeString)(WCHAR *bstr);

/* USER32 & DDEML typedefs */
typedef ATOM    (WINAPI *fn_RegisterClassW)(const WNDCLASSW *wc);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR cls, HINSTANCE inst);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_ShowWindow)(HWND, int);
typedef BOOL    (WINAPI *fn_IsIconic)(HWND);
typedef BOOL    (WINAPI *fn_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);

typedef UINT    (WINAPI *fn_DdeInitializeW)(DWORD *pidInst, void *pfnCallback, DWORD afCmd, DWORD ulRes);
typedef BOOL    (WINAPI *fn_DdeUninitialize)(DWORD idInst);
typedef void *  (WINAPI *fn_DdeCreateStringHandleW)(DWORD idInst, LPCWSTR psz, int iCodePage);
typedef BOOL    (WINAPI *fn_DdeFreeStringHandle)(DWORD idInst, void *hsz);
typedef void *  (WINAPI *fn_DdeConnect)(DWORD idInst, void *hszService, void *hszTopic, const void *pCC);
typedef BOOL    (WINAPI *fn_DdeDisconnect)(void *hConv);
typedef void *  (WINAPI *fn_DdeClientTransaction)(
    const BYTE *pData, DWORD cbData, void *hConv, void *hszItem, UINT wFmt,
    UINT wType, DWORD dwTimeout, DWORD *pdwResult
);
typedef DWORD   (WINAPI *fn_DdeGetData)(void *hData, BYTE *pDst, DWORD cbMax, DWORD cbOff);
typedef BOOL    (WINAPI *fn_DdeFreeDataHandle)(void *hData);

/* COM method call typedefs */
typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);
typedef HRESULT (WINAPI *fn_CF_CreateInstance)(void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CF_LockServer)(void *, BOOL);

typedef HRESULT (WINAPI *fn_OWS_SetSite)(void *, void *);
typedef HRESULT (WINAPI *fn_OWS_GetSite)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_OSF_Get)(void *, const GUID *, DWORD *, DWORD *);
typedef HRESULT (WINAPI *fn_OSF_Set)(void *, const GUID *, DWORD, DWORD);

typedef HRESULT (WINAPI *fn_Disp_GetTypeInfoCount)(void *, UINT *);
typedef HRESULT (WINAPI *fn_Disp_GetIDsOfNames)(void *, const GUID *, const WCHAR **, UINT, DWORD, int32_t *);
typedef HRESULT (WINAPI *fn_Disp_Invoke)(
    void *, int32_t, const GUID *, DWORD, WORD, G_DISPPARAMS *, G_VARIANT *, void *, UINT *
);
typedef HRESULT (WINAPI *fn_Dex_GetDispID)(void *, const WCHAR *, DWORD, int32_t *);
typedef HRESULT (WINAPI *fn_Dex_InvokeEx)(
    void *, int32_t, DWORD, WORD, G_DISPPARAMS *, G_VARIANT *, void *, void *
);
typedef HRESULT (WINAPI *fn_Dex_GetMemberName)(void *, int32_t, WCHAR **);
typedef HRESULT (WINAPI *fn_SUH_NotImpl0)(void *);
typedef HRESULT (WINAPI *fn_SUH_NavigateAndFind)(void *, const WCHAR *, const WCHAR *, G_VARIANT *);

static const GUID G_GUID_NULL = { 0, 0, 0, { 0, 0, 0, 0, 0, 0, 0, 0 } };
static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IDispatch = {
    0x00020400u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_CLSID_InternetExplorer = {
    0x0002DF01u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_CLSID_InternetExplorerMedium = {
    0xD5E8041Du, 0x920Fu, 0x45E9u, { 0xB8, 0xFB, 0xB1, 0xDE, 0xB8, 0x2C, 0x6E, 0x5E }
};
static const GUID G_IID_IWebBrowserApp = {
    0x0002DF05u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IWebBrowser2 = {
    0xD30C1661u, 0xCDAFu, 0x11D0u, { 0x8A, 0x3E, 0x00, 0xC0, 0x4F, 0xC9, 0xE2, 0x6E }
};
static const GUID G_IID_IServiceProvider = {
    0x6D5140C1u, 0x7436u, 0x11CEu, { 0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA }
};
static const GUID G_SID_STopLevelBrowser = {
    0xA9227C3Cu, 0x7F8Eu, 0x11D0u, { 0x8C, 0xB0, 0x00, 0xA0, 0xC9, 0x2D, 0xBF, 0xE8 }
};
static const GUID G_IID_IConnectionPointContainer = {
    0xB196B284u, 0xBAB4u, 0x101Au, { 0xB6, 0x9C, 0x00, 0xAA, 0x00, 0x34, 0x1D, 0x07 }
};
static const GUID G_IID_IConnectionPoint = {
    0xB196B286u, 0xBAB4u, 0x101Au, { 0xB6, 0x9C, 0x00, 0xAA, 0x00, 0x34, 0x1D, 0x07 }
};
static const GUID G_DIID_DWebBrowserEvents2 = {
    0x34A715A0u, 0x6587u, 0x11D0u, { 0x92, 0x4A, 0x00, 0x20, 0xAF, 0xC7, 0xAC, 0x4D }
};
static const GUID G_IID_IObjectWithSite = {
    0xFC4801A3u, 0x2BA9u, 0x11CFu, { 0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52 }
};
static const GUID G_IID_IObjectSafety = {
    0xCB5BDC81u, 0x93C1u, 0x11CFu, { 0x8F, 0x20, 0x00, 0x80, 0x5F, 0x2C, 0xD0, 0x64 }
};
static const GUID G_IID_IDispatchEx = {
    0xA6EF9860u, 0xC720u, 0x11D0u, { 0x93, 0x37, 0x00, 0xA0, 0xC9, 0x0D, 0xCA, 0xA9 }
};
static const GUID G_IID_IShellUIHelper = {
    0x729FE2F8u, 0x1EA8u, 0x11D1u, { 0x8F, 0x85, 0x00, 0xC0, 0x4F, 0xC2, 0xFB, 0xE1 }
};
static const GUID G_IID_IShellUIHelper2 = {
    0xA7FE6EDAu, 0x1932u, 0x4281u, { 0xB8, 0x81, 0x87, 0xB3, 0x1B, 0x8B, 0xC5, 0x2C }
};

static fn_SysAllocString g_SysAllocString = NULL;
static fn_DefWindowProcW g_DefWindowProcW = NULL;

/* ========================================================================= */
/* 1. Guest automation browser producer for #195 / #194                      */
/* ========================================================================= */

typedef struct {
    const void *const *vtbl;
    LONG               refs;
    int                qi_calls;
    uint32_t           magic;
} GuestAutoBrowser;

static HRESULT WINAPI gab_qi(GuestAutoBrowser *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    self->qi_calls++;
    if (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IDispatch, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IWebBrowser2, sizeof(GUID)) == 0) {
        self->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gab_addref(GuestAutoBrowser *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gab_release(GuestAutoBrowser *self) {
    return (ULONG)(--self->refs);
}

static const void *const g_gab_vtbl[3] = {
    (const void *)gab_qi,
    (const void *)gab_addref,
    (const void *)gab_release,
};

/* ========================================================================= */
/* 2. Guest browser WndProc & DDEML client callback for #197 / #196          */
/* ========================================================================= */

static int   g_dde_nav_calls  = 0;
static int   g_dde_url_calls  = 0;
static int   g_dde_name_calls = 0;
static int   g_dde_exit_calls = 0;
static int   g_dde_exit_destroy_self = 0;
static fn_IEDDE_WindowDestroyed g_dde_destroyed_fn = NULL;
static BYTE *g_reval_protect_page = NULL;
static WCHAR g_dde_last_url[256];

static LRESULT CALLBACK guest_browser_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_WM_IEDDE_DISPATCH) {
        if (wp == 1u && lp != 0) {
            const G_DDE_NAV_PARAMS *np = (const G_DDE_NAV_PARAMS *)(uintptr_t)lp;
            if (np->pszUrl) {
                wcsncpy(g_dde_last_url, np->pszUrl, 255);
                g_dde_last_url[255] = 0;
                g_dde_nav_calls++;
                return (LRESULT)G_S_OK;
            }
            return (LRESULT)G_E_FAIL;
        }
        if (wp == 2u && lp != 0) {
            WCHAR **out = (WCHAR **)(uintptr_t)lp;
            *out = g_SysAllocString(L"https://guest296.test/home");
            g_dde_url_calls++;
            return (LRESULT)G_S_OK;
        }
        if (wp == 3u && lp != 0) {
            WCHAR **out = (WCHAR **)(uintptr_t)lp;
            *out = g_SysAllocString(L"Guest \"Browser\"");
            g_dde_name_calls++;
            return (LRESULT)G_S_OK;
        }
        if (wp == 6u) {
            g_dde_exit_calls++;
            if (g_dde_exit_destroy_self && g_dde_destroyed_fn) {
                g_dde_exit_destroy_self = 0;
                (void)g_dde_destroyed_fn(hwnd);
            }
            return (LRESULT)G_S_OK;
        }
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

static void *WINAPI guest_dde_client_cb(
    UINT type, UINT fmt, void *hconv, void *hsz1, void *hsz2,
    void *hdata, ULONG_PTR dw1, ULONG_PTR dw2
) {
    (void)type; (void)fmt; (void)hconv; (void)hsz1; (void)hsz2;
    (void)hdata; (void)dw1; (void)dw2;
    return NULL;
}

/* ========================================================================= */
/* 3. Guest site (IServiceProvider + IConnectionPointContainer/CP + WB2)     */
/*    and guest external IDispatchEx / plain IDispatch for #152              */
/* ========================================================================= */

typedef struct {
    const void *const *vtbl;
    LONG               refs;
    int                advise_calls;
    int                unadvise_calls;
    int                nav_calls;
    WORD               last_flags_vt;
    uint16_t           last_flags_val;
    WCHAR              last_nav_url[128];
} GuestSite;

static HRESULT WINAPI gs_qi(GuestSite *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    if (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IServiceProvider, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IConnectionPointContainer, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IConnectionPoint, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IWebBrowser2, sizeof(GUID)) == 0) {
        self->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gs_addref(GuestSite *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI gs_release(GuestSite *self) { return (ULONG)(--self->refs); }

static HRESULT WINAPI gs_query_service(
    GuestSite *self, const GUID *sid, const GUID *iid, void **ppv
) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!sid || !iid) return G_E_POINTER;
    if (memcmp(sid, &G_SID_STopLevelBrowser, sizeof(GUID)) == 0
        || memcmp(sid, &G_IID_IWebBrowserApp, sizeof(GUID)) == 0) {
        return gs_qi(self, iid, ppv);
    }
    return G_E_NOINTERFACE;
}

static HRESULT WINAPI gs_find_cp(GuestSite *self, const GUID *iid, void **ppcp) {
    if (!ppcp) return G_E_POINTER;
    *ppcp = NULL;
    if (iid && memcmp(iid, &G_DIID_DWebBrowserEvents2, sizeof(GUID)) == 0) {
        self->refs++;
        *ppcp = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static HRESULT WINAPI gs_advise(GuestSite *self, void *sink, DWORD *cookie) {
    if (!sink || !cookie) return G_E_POINTER;
    self->advise_calls++;
    *cookie = 0x296Au;
    return G_S_OK;
}

static HRESULT WINAPI gs_unadvise(GuestSite *self, DWORD cookie) {
    if (cookie != 0x296Au) return G_E_INVALIDARG;
    self->unadvise_calls++;
    return G_S_OK;
}

static HRESULT WINAPI gs_unused(GuestSite *self) {
    (void)self;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gs_navigate(
    GuestSite *self, const WCHAR *url, const G_VARIANT *flags,
    const G_VARIANT *target, const G_VARIANT *post, const G_VARIANT *hdr
) {
    (void)target; (void)post; (void)hdr;
    if (!url || !flags) return G_E_POINTER;
    self->nav_calls++;
    self->last_flags_vt = flags->vt;
    self->last_flags_val = (uint16_t)flags->data0;
    wcsncpy(self->last_nav_url, url, 127);
    self->last_nav_url[127] = 0;
    return G_S_OK;
}

static const void *const g_site_vtbl[12] = {
    (const void *)gs_qi,            /* 0: QI */
    (const void *)gs_addref,        /* 1: AddRef */
    (const void *)gs_release,       /* 2: Release */
    (const void *)gs_query_service, /* 3: IServiceProvider::QueryService */
    (const void *)gs_find_cp,       /* 4: IConnectionPointContainer::FindConnectionPoint */
    (const void *)gs_advise,        /* 5: IConnectionPoint::Advise */
    (const void *)gs_unadvise,      /* 6: IConnectionPoint::Unadvise */
    (const void *)gs_unused,        /* 7 */
    (const void *)gs_unused,        /* 8 */
    (const void *)gs_unused,        /* 9 */
    (const void *)gs_unused,        /* 10 */
    (const void *)gs_navigate,      /* 11: IWebBrowser::Navigate */
};

typedef struct {
    const void *const *vtbl;
    LONG               refs;
    int                supports_dispex;
    int                invoke_calls;
    int                invoke_ex_calls;
    int32_t            last_dispid;
    UINT               last_arg_err_written;
} GuestExternalDisp;

static HRESULT WINAPI gext_qi(GuestExternalDisp *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    if (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IDispatch, sizeof(GUID)) == 0
        || (self->supports_dispex && memcmp(riid, &G_IID_IDispatchEx, sizeof(GUID)) == 0)) {
        self->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gext_addref(GuestExternalDisp *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI gext_release(GuestExternalDisp *self) { return (ULONG)(--self->refs); }

static HRESULT WINAPI gext_get_type_info_count(GuestExternalDisp *self, UINT *pct) {
    (void)self;
    if (pct) *pct = 0;
    return G_S_OK;
}

static HRESULT WINAPI gext_get_type_info(GuestExternalDisp *self, UINT i, DWORD l, void **pp) {
    (void)self; (void)i; (void)l;
    if (pp) *pp = NULL;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gext_get_ids_of_names(
    GuestExternalDisp *self, const GUID *riid, const WCHAR **names, UINT cNames,
    DWORD lcid, int32_t *ids
) {
    (void)self; (void)riid; (void)lcid;
    if (!names || !ids || cNames == 0) return G_E_INVALIDARG;
    if (wcscmp(names[0], L"HostPing") == 0) {
        ids[0] = 9;
        return G_S_OK;
    }
    ids[0] = -1;
    return G_DISP_E_UNKNOWNNAME;
}

static HRESULT WINAPI gext_invoke(
    GuestExternalDisp *self, int32_t dispid, const GUID *riid, DWORD lcid, WORD flags,
    G_DISPPARAMS *dp, G_VARIANT *res, void *ei, UINT *argErr
) {
    (void)riid; (void)lcid; (void)flags; (void)dp; (void)ei;
    self->invoke_calls++;
    self->last_dispid = dispid;
    if (res) {
        res->vt = G_VT_I2;
        res->data0 = (uint64_t)(uint16_t)(dispid * 11);
    }
    if (argErr) {
        *argErr = 0x42u;
        self->last_arg_err_written = 0x42u;
    }
    return G_S_OK;
}

static HRESULT WINAPI gext_get_disp_id(
    GuestExternalDisp *self, const WCHAR *name, DWORD grf, int32_t *pid
) {
    (void)self; (void)grf;
    if (!name || !pid) return G_E_POINTER;
    if (wcscmp(name, L"HostPing") == 0) {
        *pid = 9;
        return G_S_OK;
    }
    *pid = -1;
    return G_DISP_E_UNKNOWNNAME;
}

static HRESULT WINAPI gext_invoke_ex(
    GuestExternalDisp *self, int32_t dispid, DWORD lcid, WORD flags,
    G_DISPPARAMS *dp, G_VARIANT *res, void *ei, void *sp
) {
    (void)lcid; (void)flags; (void)dp; (void)ei; (void)sp;
    self->invoke_ex_calls++;
    self->last_dispid = dispid;
    if (res) {
        res->vt = G_VT_I2;
        res->data0 = (uint64_t)(uint16_t)(dispid + 200);
    }
    if (g_reval_protect_page) {
        DWORD prev_p = 0;
        (void)VirtualProtect(g_reval_protect_page, PAGE_STRIDE, PAGE_NOACCESS, &prev_p);
        g_reval_protect_page = NULL;
    }
    return G_S_OK;
}

static HRESULT WINAPI gext_member_name(GuestExternalDisp *self, int32_t id, WCHAR **pbstr) {
    (void)self;
    if (!pbstr) return G_E_POINTER;
    *pbstr = (id == 9) ? g_SysAllocString(L"HostPing") : NULL;
    return *pbstr ? G_S_OK : G_DISP_E_MEMBERNOTFOUND;
}

static HRESULT WINAPI gext_notimpl(GuestExternalDisp *self) {
    (void)self;
    return G_E_NOTIMPL;
}

static const void *const g_ext_vtbl[15] = {
    (const void *)gext_qi,                  /* 0 */
    (const void *)gext_addref,              /* 1 */
    (const void *)gext_release,             /* 2 */
    (const void *)gext_get_type_info_count, /* 3 */
    (const void *)gext_get_type_info,       /* 4 */
    (const void *)gext_get_ids_of_names,    /* 5 */
    (const void *)gext_invoke,              /* 6 */
    (const void *)gext_get_disp_id,         /* 7 */
    (const void *)gext_invoke_ex,           /* 8 */
    (const void *)gext_notimpl,             /* 9 */
    (const void *)gext_notimpl,             /* 10 */
    (const void *)gext_notimpl,             /* 11 */
    (const void *)gext_member_name,         /* 12 */
    (const void *)gext_notimpl,             /* 13 */
    (const void *)gext_notimpl,             /* 14 */
};

int main(void) {
    HMODULE shdocvw  = LoadLibraryW(L"shdocvw.dll");
    HMODULE user32   = LoadLibraryW(L"user32.dll");
    HMODULE ole32    = LoadLibraryW(L"ole32.dll");
    HMODULE oleaut32 = LoadLibraryW(L"oleaut32.dll");
    CHECK(shdocvw && user32 && ole32 && oleaut32);

    /* Ordinal-only (-noname) resolution checks */
    fn_CShellUIHelper_CreateInstance2 pCreateHelper =
        (fn_CShellUIHelper_CreateInstance2)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(152));
    fn_IECleanUpAutomationObject pCleanupAuto =
        (fn_IECleanUpAutomationObject)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(194));
    fn_IEOnFirstBrowserCreation pFirstBrowser =
        (fn_IEOnFirstBrowserCreation)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(195));
    fn_IEDDE_WindowDestroyed pDdeDestroyed =
        (fn_IEDDE_WindowDestroyed)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(196));
    fn_IEDDE_NewWindow pDdeNewWindow =
        (fn_IEDDE_NewWindow)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(197));
    CHECK(pCreateHelper && pCleanupAuto && pFirstBrowser && pDdeDestroyed && pDdeNewWindow);
    g_dde_destroyed_fn = pDdeDestroyed;

    CHECK(GetProcAddress(shdocvw, "CShellUIHelper_CreateInstance2") == NULL);
    CHECK(GetProcAddress(shdocvw, "IECleanUpAutomationObject") == NULL);
    CHECK(GetProcAddress(shdocvw, "IEOnFirstBrowserCreation") == NULL);
    CHECK(GetProcAddress(shdocvw, "IEDDE_WindowDestroyed") == NULL);
    CHECK(GetProcAddress(shdocvw, "IEDDE_NewWindow") == NULL);
    CHECK(GetProcAddress(shdocvw, "#152") == NULL);
    CHECK(GetProcAddress(shdocvw, "#194") == NULL);
    CHECK(GetProcAddress(shdocvw, "#195") == NULL);
    CHECK(GetProcAddress(shdocvw, "#196") == NULL);
    CHECK(GetProcAddress(shdocvw, "#197") == NULL);

    GET(ole32, fn_CoGetClassObject, CoGetClassObject);
    GET(ole32, fn_CoCreateInstance, CoCreateInstance);
    GET(oleaut32, fn_SysAllocString, SysAllocString);
    GET(oleaut32, fn_SysFreeString, SysFreeString);
    g_SysAllocString = pSysAllocString;

    GET(user32, fn_RegisterClassW, RegisterClassW);
    GET(user32, fn_UnregisterClassW, UnregisterClassW);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);
    GET(user32, fn_DefWindowProcW, DefWindowProcW);
    GET(user32, fn_ShowWindow, ShowWindow);
    GET(user32, fn_IsIconic, IsIconic);
    GET(user32, fn_PeekMessageW, PeekMessageW);
    g_DefWindowProcW = pDefWindowProcW;

    GET(user32, fn_DdeInitializeW, DdeInitializeW);
    GET(user32, fn_DdeUninitialize, DdeUninitialize);
    GET(user32, fn_DdeCreateStringHandleW, DdeCreateStringHandleW);
    GET(user32, fn_DdeFreeStringHandle, DdeFreeStringHandle);
    GET(user32, fn_DdeConnect, DdeConnect);
    GET(user32, fn_DdeDisconnect, DdeDisconnect);
    GET(user32, fn_DdeClientTransaction, DdeClientTransaction);
    GET(user32, fn_DdeGetData, DdeGetData);
    GET(user32, fn_DdeFreeDataHandle, DdeFreeDataHandle);

    /* Guard page pair (RW page followed by PAGE_NOACCESS page at 0x4000 stride) */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *guard = pages + PAGE_STRIDE;

    /* ===================================================================== */
    /* Part A: #197 IEDDE_NewWindow & #196 IEDDE_WindowDestroyed + DDEML     */
    /*         (runs before #195 so delayed XTYP_EXECUTE -> 0x70B is tested) */
    /* ===================================================================== */
    CHECK(!pDdeNewWindow(NULL));
    CHECK(!pDdeNewWindow((HWND)(uintptr_t)0xDEADu));
    CHECK(!pDdeDestroyed(NULL));

    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = guest_browser_wndproc;
    wc.lpszClassName = L"ZeroAuto296BrowserClass";
    CHECK(pRegisterClassW(&wc) != 0);

    HWND w1 = pCreateWindowExW(
        0, L"ZeroAuto296BrowserClass", L"Browser 1", WS_POPUP | WS_VISIBLE,
        0, 0, 80, 60, NULL, NULL, NULL, NULL
    );
    HWND w2 = pCreateWindowExW(
        0, L"ZeroAuto296BrowserClass", L"Browser 2", WS_POPUP | WS_VISIBLE,
        0, 0, 80, 60, NULL, NULL, NULL, NULL
    );
    CHECK(w1 != NULL && w2 != NULL);

    CHECK(pDdeNewWindow(w1));
    CHECK(!pDdeNewWindow(w1)); /* duplicate rejected */
    CHECK(pDdeNewWindow(w2));

    DWORD dde_client = 0;
    CHECK(pDdeInitializeW(&dde_client, (void *)guest_dde_client_cb, G_APPCMD_CLIENTONLY, 0) == 0);
    CHECK(dde_client != 0);

    void *hSvc  = pDdeCreateStringHandleW(dde_client, L"IEXPLORE", G_CP_WINUNICODE);
    void *hList = pDdeCreateStringHandleW(dde_client, L"WWW_ListWindows", G_CP_WINUNICODE);
    void *hInfo = pDdeCreateStringHandleW(dde_client, L"WWW_GetWindowInfo", G_CP_WINUNICODE);
    void *hAct  = pDdeCreateStringHandleW(dde_client, L"WWW_Activate", G_CP_WINUNICODE);
    void *hOpen = pDdeCreateStringHandleW(dde_client, L"WWW_OpenURL", G_CP_WINUNICODE);
    void *hExit = pDdeCreateStringHandleW(dde_client, L"WWW_Exit", G_CP_WINUNICODE);
    void *hAll  = pDdeCreateStringHandleW(dde_client, L"0xFFFFFFFF", G_CP_WINUNICODE);
    CHECK(hSvc && hList && hInfo && hAct && hOpen && hExit && hAll);

    /* 1. WWW_ListWindows -> [id1, id2, 0] */
    void *conv = pDdeConnect(dde_client, hSvc, hList, NULL);
    CHECK(conv != NULL);
    void *hData = pDdeClientTransaction(NULL, 0, conv, hAll, G_CF_TEXT, G_XTYP_REQUEST, 5000, NULL);
    CHECK(hData != NULL);
    uint32_t ids[8];
    memset(ids, 0xCC, sizeof(ids));
    DWORD got = pDdeGetData(hData, (BYTE *)ids, sizeof(ids), 0);
    CHECK(got == 12u && ids[0] != 0u && ids[1] != 0u && ids[0] != ids[1] && ids[2] == 0u);
    uint32_t id1 = ids[0], id2 = ids[1];
    CHECK(pDdeFreeDataHandle(hData));
    CHECK(pDdeDisconnect(conv));

    /* 2. WWW_GetWindowInfo -> guest WndProc 0x705 wParam=2/3 + quoted ANSI payload */
    WCHAR id1_w[32];
    swprintf(id1_w, 32, L"%u", id1);
    void *hId1 = pDdeCreateStringHandleW(dde_client, id1_w, G_CP_WINUNICODE);
    CHECK(hId1 != NULL);
    conv = pDdeConnect(dde_client, hSvc, hInfo, NULL);
    CHECK(conv != NULL);
    hData = pDdeClientTransaction(NULL, 0, conv, hId1, G_CF_TEXT, G_XTYP_REQUEST, 5000, NULL);
    CHECK(hData != NULL);
    char info_buf[128];
    memset(info_buf, 0, sizeof(info_buf));
    got = pDdeGetData(hData, (BYTE *)info_buf, sizeof(info_buf), 0);
    CHECK(got > 0 && strcmp(info_buf, "\"https://guest296.test/home\",\"Guest \\\"Browser\\\"\"") == 0);
    CHECK(g_dde_url_calls == 1 && g_dde_name_calls == 1);
    CHECK(pDdeFreeDataHandle(hData));
    CHECK(pDdeDisconnect(conv));

    /* 3. WWW_Activate restores minimized w2 and returns id2 */
    pShowWindow(w2, G_SW_MINIMIZE);
    CHECK(pIsIconic(w2));
    WCHAR id2_w[32];
    swprintf(id2_w, 32, L"%u", id2);
    void *hId2 = pDdeCreateStringHandleW(dde_client, id2_w, G_CP_WINUNICODE);
    CHECK(hId2 != NULL);
    conv = pDdeConnect(dde_client, hSvc, hAct, NULL);
    CHECK(conv != NULL);
    hData = pDdeClientTransaction(NULL, 0, conv, hId2, G_CF_TEXT, G_XTYP_REQUEST, 5000, NULL);
    CHECK(hData != NULL);
    uint32_t act_id = 0;
    CHECK(pDdeGetData(hData, (BYTE *)&act_id, 4u, 0) == 4u && act_id == id2);
    CHECK(!pIsIconic(w2));
    CHECK(pDdeFreeDataHandle(hData));
    CHECK(pDdeDisconnect(conv));

    /* 4. WWW_OpenURL dispatches through #162 CDDEAuto_Navigate to guest WndProc 0x705 wParam=1 */
    WCHAR open_arg[128];
    swprintf(open_arg, 128, L"\"https://guest296.test/nav\",,%u", id1);
    void *hOpenArg = pDdeCreateStringHandleW(dde_client, open_arg, G_CP_WINUNICODE);
    CHECK(hOpenArg != NULL);
    conv = pDdeConnect(dde_client, hSvc, hOpen, NULL);
    CHECK(conv != NULL);
    hData = pDdeClientTransaction(NULL, 0, conv, hOpenArg, G_CF_TEXT, G_XTYP_REQUEST, 5000, NULL);
    CHECK(hData != NULL);
    int32_t nav_code = 0;
    CHECK(pDdeGetData(hData, (BYTE *)&nav_code, 4u, 0) == 4u && nav_code == -2);
    CHECK(g_dde_nav_calls == 1 && wcscmp(g_dde_last_url, L"https://guest296.test/nav") == 0);
    CHECK(pDdeFreeDataHandle(hData));
    CHECK(pDdeDisconnect(conv));

    /* 5. Delayed XTYP_EXECUTE WWW_Exit before #195 -> #195 posts 0x70B -> direct WWW_Exit + XTYP_POKE */
    conv = pDdeConnect(dde_client, hSvc, hExit, NULL);
    CHECK(conv != NULL);
    BYTE nul_cmd[2] = { 0, 0 };
    DWORD exec_res = 0;
    CHECK(pDdeClientTransaction(nul_cmd, 2u, conv, NULL, 0, G_XTYP_EXECUTE, 5000, &exec_res) != NULL);
    CHECK(g_dde_exit_calls == 0);

    pFirstBrowser(NULL);
    MSG msg;
    int saw_delayed = 0;
    while (pPeekMessageW(&msg, w1, G_WM_IEDDE_DELAYED_EXECUTE, G_WM_IEDDE_DELAYED_EXECUTE, G_PM_REMOVE)) {
        if (msg.message == G_WM_IEDDE_DELAYED_EXECUTE) saw_delayed = 1;
    }
    CHECK(saw_delayed == 1);

    CHECK(pDdeClientTransaction(nul_cmd, 2u, conv, NULL, 0, G_XTYP_EXECUTE, 5000, &exec_res) != NULL);
    CHECK(g_dde_exit_calls == 1);
    CHECK(pDdeClientTransaction(nul_cmd, 1u, conv, hAll, G_CF_TEXT, G_XTYP_POKE, 5000, &exec_res) != NULL);
    CHECK(g_dde_exit_calls == 2);
    CHECK(pDdeDisconnect(conv));

    /* 6. Destroy w1 -> w2 still listed; re-entrant destroy of last window w2 inside WWW_Exit
     *    unregisters IEXPLORE immediately and defers DdeUninitialize until re-register. */
    CHECK(pDdeDestroyed(w1));
    CHECK(!pDdeDestroyed(w1));
    conv = pDdeConnect(dde_client, hSvc, hList, NULL);
    CHECK(conv != NULL);
    hData = pDdeClientTransaction(NULL, 0, conv, hAll, G_CF_TEXT, G_XTYP_REQUEST, 5000, NULL);
    CHECK(hData != NULL);
    got = pDdeGetData(hData, (BYTE *)ids, sizeof(ids), 0);
    CHECK(got == 8u && ids[0] == id2 && ids[1] == 0u);
    CHECK(pDdeFreeDataHandle(hData));
    CHECK(pDdeDisconnect(conv));

    conv = pDdeConnect(dde_client, hSvc, hExit, NULL);
    CHECK(conv != NULL);
    g_dde_exit_destroy_self = 1;
    CHECK(pDdeClientTransaction(nul_cmd, 2u, conv, NULL, 0, G_XTYP_EXECUTE, 5000, &exec_res) != NULL);
    CHECK(pDdeDisconnect(conv));
    CHECK(pDdeConnect(dde_client, hSvc, hList, NULL) == NULL);

    /* Re-register w1 cleanly after deferred DdeUninitialize, verify live, then tear down. */
    CHECK(pDdeNewWindow(w1));
    conv = pDdeConnect(dde_client, hSvc, hList, NULL);
    CHECK(conv != NULL);
    hData = pDdeClientTransaction(NULL, 0, conv, hAll, G_CF_TEXT, G_XTYP_REQUEST, 5000, NULL);
    CHECK(hData != NULL);
    got = pDdeGetData(hData, (BYTE *)ids, sizeof(ids), 0);
    CHECK(got == 8u && ids[0] != 0u && ids[1] == 0u);
    CHECK(pDdeFreeDataHandle(hData));
    CHECK(pDdeDisconnect(conv));
    CHECK(pDdeDestroyed(w1));
    CHECK(pDdeConnect(dde_client, hSvc, hList, NULL) == NULL);

    CHECK(pDdeFreeStringHandle(dde_client, hOpenArg));
    CHECK(pDdeFreeStringHandle(dde_client, hId2));
    CHECK(pDdeFreeStringHandle(dde_client, hId1));
    CHECK(pDdeFreeStringHandle(dde_client, hAll));
    CHECK(pDdeFreeStringHandle(dde_client, hExit));
    CHECK(pDdeFreeStringHandle(dde_client, hOpen));
    CHECK(pDdeFreeStringHandle(dde_client, hAct));
    CHECK(pDdeFreeStringHandle(dde_client, hInfo));
    CHECK(pDdeFreeStringHandle(dde_client, hList));
    CHECK(pDdeFreeStringHandle(dde_client, hSvc));
    CHECK(pDdeUninitialize(dde_client));
    CHECK(pDestroyWindow(w1));
    CHECK(pDestroyWindow(w2));
    CHECK(pUnregisterClassW(L"ZeroAuto296BrowserClass", NULL));
    pCleanupAuto();

    /* ===================================================================== */
    /* Part B: #195 IEOnFirstBrowserCreation & #194 IECleanUpAutomationObject */
    /* ===================================================================== */
    pCleanupAuto(); /* idempotent when nothing registered */

    GuestAutoBrowser prod1 = { g_gab_vtbl, 1, 0, 0x1951u };
    pFirstBrowser(&prod1);
    CHECK(prod1.refs == 2);

    void *cf = NULL;
    CHECK(pCoGetClassObject(
        &G_CLSID_InternetExplorer, G_CLSCTX_LOCAL_SERVER, NULL, &G_IID_IClassFactory, &cf
    ) == G_S_OK && cf != NULL);
    const void *const *cf_vtbl = *(const void *const *const *)cf;
    fn_QI                cf_qi     = (fn_QI)cf_vtbl[0];
    fn_AddRef            cf_addref = (fn_AddRef)cf_vtbl[1];
    fn_Release           cf_rel    = (fn_Release)cf_vtbl[2];
    fn_CF_CreateInstance cf_create = (fn_CF_CreateInstance)cf_vtbl[3];
    fn_CF_LockServer     cf_lock   = (fn_CF_LockServer)cf_vtbl[4];

    /* Hardening: output overlapping live class factory header is rejected without corruption */
    CHECK(cf_qi(cf, &G_IID_IUnknown, (void **)cf) == G_E_POINTER);
    CHECK(cf_create(cf, NULL, &G_IID_IWebBrowser2, (void **)cf) == G_E_POINTER);
    CHECK(prod1.refs == 2);

    /* Hardening: copied class factory header rejected on all 5 slots without consuming prod1 */
    const void *copied_cf[1] = { *(const void *const *)cf };
    void *cf_bad_out = (void *)(uintptr_t)0x55u;
    CHECK(cf_qi(copied_cf, &G_IID_IClassFactory, &cf_bad_out) == G_E_INVALIDARG && cf_bad_out == NULL);
    CHECK(cf_addref(copied_cf) == 0u);
    CHECK(cf_rel(copied_cf) == 0u);
    cf_bad_out = (void *)(uintptr_t)0x55u;
    CHECK(cf_create(copied_cf, NULL, &G_IID_IWebBrowser2, &cf_bad_out) == G_E_INVALIDARG && cf_bad_out == NULL);
    CHECK(cf_lock(copied_cf, TRUE) == G_E_INVALIDARG);
    CHECK(prod1.refs == 2);

    /* Hardening: tampered live class factory header rejected until restored */
    uintptr_t orig_cf_slot = *(uintptr_t *)cf;
    *(uintptr_t *)cf = (uintptr_t)0xDEADBEEFu;
    cf_bad_out = (void *)(uintptr_t)0x66u;
    CHECK(cf_qi(cf, &G_IID_IUnknown, &cf_bad_out) == G_E_INVALIDARG && cf_bad_out == NULL);
    CHECK(cf_addref(cf) == 0u);
    CHECK(cf_rel(cf) == 0u);
    CHECK(cf_create(cf, NULL, &G_IID_IWebBrowser2, &cf_bad_out) == G_E_INVALIDARG);
    CHECK(cf_lock(cf, TRUE) == G_E_INVALIDARG);
    CHECK(prod1.refs == 2);
    *(uintptr_t *)cf = orig_cf_slot;

    /* Non-null pUnkOuter -> CLASS_E_NOAGGREGATION without consuming prod1 */
    void *agg_out = (void *)(uintptr_t)0x1;
    CHECK(cf_create(cf, &prod1, &G_IID_IWebBrowser2, &agg_out) == G_CLASS_E_NOAGGREGATION);
    CHECK(agg_out == NULL && prod1.refs == 2);

    /* Positive consumption via CoCreateInstance -> one-shot QI handoff + slot release */
    void *wb2 = NULL;
    CHECK(pCoCreateInstance(
        &G_CLSID_InternetExplorer, NULL, G_CLSCTX_LOCAL_SERVER, &G_IID_IWebBrowser2, &wb2
    ) == G_S_OK);
    CHECK(wb2 == (void *)&prod1 && ((GuestAutoBrowser *)wb2)->magic == 0x1951u);
    CHECK(prod1.qi_calls == 1 && prod1.refs == 2);
    gab_release(&prod1);
    CHECK(prod1.refs == 1);

    /* Second activation fails honestly (one-shot already consumed) */
    void *wb2_second = (void *)(uintptr_t)0x1;
    CHECK(pCoCreateInstance(
        &G_CLSID_InternetExplorer, NULL, G_CLSCTX_LOCAL_SERVER, &G_IID_IWebBrowser2, &wb2_second
    ) == G_E_FAIL && wb2_second == NULL);

    /* LockServer(TRUE/FALSE) */
    CHECK(cf_lock(cf, TRUE) == G_S_OK);
    CHECK(cf_lock(cf, FALSE) == G_S_OK);

    /* Callback revalidation on held automation producer: corrupt QI slot to RW data */
    const void *bad_gab_vtbl[3] = {
        (const void *)(pages + 16), /* non-executable RW data */
        (const void *)gab_addref,
        (const void *)gab_release,
    };
    GuestAutoBrowser prod_reval = { g_gab_vtbl, 1, 0, 0x1959u };
    pFirstBrowser(&prod_reval);
    CHECK(prod_reval.refs == 2);
    prod_reval.vtbl = bad_gab_vtbl;
    void *bad_out = NULL;
    CHECK(pCoCreateInstance(
        &G_CLSID_InternetExplorer, NULL, G_CLSCTX_LOCAL_SERVER, &G_IID_IDispatch, &bad_out
    ) == G_E_POINTER && bad_out == NULL);
    CHECK(prod_reval.refs == 1); /* slot released via valid Release slot */

    /* Register prod2, then #194 IECleanUpAutomationObject releases & revokes cleanly */
    GuestAutoBrowser prod2 = { g_gab_vtbl, 1, 0, 0x1942u };
    pFirstBrowser(&prod2);
    CHECK(prod2.refs == 2);
    pCleanupAuto();
    CHECK(prod2.refs == 1);
    CHECK(cf_create(cf, NULL, &G_IID_IDispatch, &wb2_second) == G_E_FAIL);
    /* Revoking the overrides restores both built-in IEFRAME factories. */
    const GUID *classes[] = { &G_CLSID_InternetExplorer, &G_CLSID_InternetExplorerMedium };
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(pCoCreateInstance(classes[i], NULL, G_CLSCTX_LOCAL_SERVER,
                                &G_IID_IDispatch, &wb2_second) == G_S_OK);
        CHECK(wb2_second && wb2_second != &prod2 && prod2.refs == 1);
        ((fn_Release)(*(const void *const *const *)wb2_second)[2])(wb2_second);
    }
    CHECK(cf_rel(cf) == 0u);
    /* Hardening: stale released class factory rejected on all 5 slots */
    cf_bad_out = (void *)(uintptr_t)0x77u;
    CHECK(cf_qi(cf, &G_IID_IUnknown, &cf_bad_out) == G_E_INVALIDARG && cf_bad_out == NULL);
    CHECK(cf_addref(cf) == 0u);
    CHECK(cf_rel(cf) == 0u);
    CHECK(cf_create(cf, NULL, &G_IID_IDispatch, &cf_bad_out) == G_E_INVALIDARG);
    CHECK(cf_lock(cf, TRUE) == G_E_INVALIDARG);

    /* Guard-page invalid pointer safely ignored */
    pFirstBrowser(guard);
    pCleanupAuto();

    /* ===================================================================== */
    /* Part C: #152 CShellUIHelper_CreateInstance2                           */
    /* ===================================================================== */
    void *out_ptr = (void *)(uintptr_t)0x1;
    CHECK(pCreateHelper(NULL, &G_IID_IShellUIHelper, NULL, NULL) == G_E_POINTER);
    CHECK(pCreateHelper((void **)(void *)guard, &G_IID_IShellUIHelper, NULL, NULL) == G_E_POINTER);
    CHECK(pCreateHelper(&out_ptr, NULL, NULL, NULL) == G_E_POINTER && out_ptr == NULL);
    CHECK(pCreateHelper(&out_ptr, (const GUID *)(const void *)guard, NULL, NULL) == G_E_POINTER);
    CHECK(pCreateHelper(&out_ptr, &G_IID_IShellUIHelper, guard, NULL) == G_E_POINTER);
    CHECK(pCreateHelper(&out_ptr, &G_IID_IShellUIHelper, NULL, guard) == G_E_POINTER);
    CHECK(pCreateHelper(&out_ptr, &G_CLSID_InternetExplorer, NULL, NULL) == G_E_NOINTERFACE);
    /* Unverified IShellUIHelper2..9 interfaces are withheld (E_NOINTERFACE) */
    CHECK(pCreateHelper(&out_ptr, &G_IID_IShellUIHelper2, NULL, NULL) == G_E_NOINTERFACE);

    /* Unaligned (+1) ppv and (+1) riid with live guest site + IDispatchEx */
    GuestSite site = { g_site_vtbl, 1, 0, 0, 0, 0, 0, { 0 } };
    GuestExternalDisp ext_dex = { g_ext_vtbl, 1, 1, 0, 0, -99, 0 };

    BYTE raw_iid[32];
    BYTE raw_ppv[24];
    memset(raw_iid, 0xAA, sizeof(raw_iid));
    memset(raw_ppv, 0xBB, sizeof(raw_ppv));
    memcpy(raw_iid + 1, &G_IID_IShellUIHelper, sizeof(GUID));

    CHECK(pCreateHelper(
        (void **)(void *)(raw_ppv + 1),
        (const GUID *)(const void *)(raw_iid + 1),
        &site,
        &ext_dex
    ) == G_S_OK);
    CHECK(raw_ppv[0] == 0xBB && raw_iid[0] == 0xAA);

    void *helper = NULL;
    memcpy(&helper, raw_ppv + 1, sizeof(void *));
    CHECK(helper != NULL && site.advise_calls == 1);

    const void *const *h_vtbl = *(const void *const *const *)helper;
    fn_QI                    h_qi     = (fn_QI)h_vtbl[0];
    fn_AddRef                h_addref = (fn_AddRef)h_vtbl[1];
    fn_Release               h_rel    = (fn_Release)h_vtbl[2];
    fn_Disp_GetTypeInfoCount h_gtic   = (fn_Disp_GetTypeInfoCount)h_vtbl[3];
    fn_SUH_NotImpl0          h_rfbm   = (fn_SUH_NotImpl0)h_vtbl[7];

    /* Canonical COM identity & exact tearoff offsets (+0x08, +0x10, +0x18) */
    void *unk1 = NULL, *ows = NULL, *osf = NULL, *dex = NULL, *unk2 = NULL;
    void *bad_suh2 = (void *)(uintptr_t)0x1u;
    CHECK(h_qi(helper, &G_IID_IUnknown, &unk1) == G_S_OK);
    CHECK(h_qi(helper, &G_IID_IObjectWithSite, &ows) == G_S_OK && ows != NULL);
    CHECK(h_qi(helper, &G_IID_IObjectSafety, &osf) == G_S_OK && osf != NULL);
    CHECK(h_qi(helper, &G_IID_IDispatchEx, &dex) == G_S_OK && dex != NULL);
    CHECK(h_qi(helper, &G_IID_IShellUIHelper2, &bad_suh2) == G_E_NOINTERFACE && bad_suh2 == NULL);
    const void *const *dex_vtbl = *(const void *const *const *)dex;
    CHECK(((fn_QI)dex_vtbl[0])(dex, &G_IID_IUnknown, &unk2) == G_S_OK);
    CHECK(unk1 == unk2);
    CHECK((uintptr_t)ows - (uintptr_t)unk1 == sizeof(void *));
    CHECK((uintptr_t)osf - (uintptr_t)unk1 == 2u * sizeof(void *));
    CHECK((uintptr_t)dex - (uintptr_t)unk1 == 3u * sizeof(void *));
    ((fn_Release)(*(const void *const *const *)unk1)[2])(unk1);
    ((fn_Release)(*(const void *const *const *)unk2)[2])(unk2);

    /* IObjectSafety with unaligned (+1) output DWORDs */
    const void *const *osf_vtbl = *(const void *const *const *)osf;
    fn_OSF_Get osf_get = (fn_OSF_Get)osf_vtbl[3];
    fn_OSF_Set osf_set = (fn_OSF_Set)osf_vtbl[4];
    BYTE raw_dw[16];
    memset(raw_dw, 0xEE, sizeof(raw_dw));
    CHECK(osf_get(osf, &G_IID_IUnknown, (DWORD *)(void *)(raw_dw + 1), (DWORD *)(void *)(raw_dw + 9)) == G_E_NOINTERFACE);
    CHECK(osf_set(osf, &G_IID_IDispatch, 2u, 2u) == G_E_FAIL);
    CHECK(osf_set(osf, &G_IID_IDispatch, 1u, 1u) == G_S_OK);
    CHECK(osf_get(osf, &G_IID_IDispatch, (DWORD *)(void *)(raw_dw + 1), (DWORD *)(void *)(raw_dw + 9)) == G_S_OK);
    DWORD sup = 0, ena = 0;
    memcpy(&sup, raw_dw + 1, 4u);
    memcpy(&ena, raw_dw + 9, 4u);
    CHECK(sup == 1u && ena == 1u && raw_dw[0] == 0xEE);

    /* IDispatchEx::GetDispID + InvokeEx + GetMemberName + 9-arg IDispatch::Invoke */
    fn_Dex_GetDispID      dex_get_id   = (fn_Dex_GetDispID)dex_vtbl[7];
    fn_Dex_InvokeEx       dex_inv_ex   = (fn_Dex_InvokeEx)dex_vtbl[8];
    fn_Dex_GetMemberName  dex_mem_name = (fn_Dex_GetMemberName)dex_vtbl[12];
    fn_Disp_GetIDsOfNames disp_get_ids = (fn_Disp_GetIDsOfNames)h_vtbl[5];
    fn_Disp_Invoke        disp_invoke  = (fn_Disp_Invoke)h_vtbl[6];

    int32_t dispid = -1;
    CHECK(dex_get_id(dex, L"HostPing", 0u, &dispid) == G_S_OK);
    CHECK(dispid == 9 + G_EXT_DISPID_OFFSET);

    const WCHAR *name_arr[1] = { L"HostPing" };
    int32_t dispid2 = -1;
    CHECK(disp_get_ids(helper, &G_GUID_NULL, name_arr, 1u, 0u, &dispid2) == G_S_OK);
    CHECK(dispid2 == 9 + G_EXT_DISPID_OFFSET);

    G_DISPPARAMS dp = { NULL, NULL, 0u, 0u };
    G_VARIANT vr;
    memset(&vr, 0, sizeof(vr));
    CHECK(dex_inv_ex(dex, dispid, 0u, 1u, &dp, &vr, NULL, NULL) == G_S_OK);
    CHECK(vr.vt == G_VT_I2 && vr.data0 == 209u && ext_dex.invoke_ex_calls == 1 && ext_dex.last_dispid == 9);

    G_VARIANT vr9;
    memset(&vr9, 0, sizeof(vr9));
    UINT arg_err = 0u;
    CHECK(disp_invoke(helper, dispid, &G_GUID_NULL, 0u, 1u, &dp, &vr9, NULL, &arg_err) == G_S_OK);
    CHECK(vr9.vt == G_VT_I2 && vr9.data0 == 99u && arg_err == 0x42u && ext_dex.invoke_calls == 1);

    WCHAR *mname = NULL;
    CHECK(dex_mem_name(dex, 9, &mname) == G_S_OK && mname != NULL && wcscmp(mname, L"HostPing") == 0);
    pSysFreeString(mname);

    /* Retail special-case: msIsMetaReferrerAvailable -> 0x53 -> DISP_E_MEMBERNOTFOUND */
    int32_t meta_id = -1;
    CHECK(dex_get_id(dex, L"msIsMetaReferrerAvailable", 0u, &meta_id) == G_S_OK && meta_id == 0x53);
    CHECK(dex_inv_ex(dex, meta_id, 0u, 1u, &dp, NULL, NULL, NULL) == G_DISP_E_MEMBERNOTFOUND);

    /* IShellUIHelper::NavigateAndFind (slot 14) -> GuestSite::Navigate (slot 11) */
    fn_SUH_NavigateAndFind suh_nav = (fn_SUH_NavigateAndFind)h_vtbl[14];
    CHECK(suh_nav(helper, L"https://guest296.test/find", L"term", NULL) == G_S_OK);
    CHECK(site.nav_calls == 1 && site.last_flags_vt == G_VT_I2 && site.last_flags_val == 0x0300u);
    CHECK(wcscmp(site.last_nav_url, L"https://guest296.test/find") == 0);

    /* IObjectWithSite::GetSite + SetSite(NULL) unadvise & release */
    const void *const *ows_vtbl = *(const void *const *const *)ows;
    fn_OWS_SetSite ows_set = (fn_OWS_SetSite)ows_vtbl[3];
    fn_OWS_GetSite ows_get = (fn_OWS_GetSite)ows_vtbl[4];
    void *got_site = NULL;
    CHECK(ows_get(ows, &G_IID_IServiceProvider, &got_site) == G_S_OK && got_site == (void *)&site);
    gs_release(&site);
    CHECK(ows_set(ows, NULL) == G_S_OK && site.unadvise_calls == 1);
    CHECK(ows_get(ows, &G_IID_IUnknown, &got_site) == G_E_FAIL && got_site == NULL);

    /* Hardening: output pointers overlapping live ShellUIHelper header are rejected */
    CHECK(pCreateHelper((void **)helper, &G_IID_IShellUIHelper, NULL, NULL) == G_E_POINTER);
    CHECK(h_qi(helper, &G_IID_IUnknown, (void **)helper) == G_E_POINTER);
    CHECK(h_gtic(helper, (UINT *)ows) == G_E_POINTER);
    CHECK(osf_get(osf, &G_IID_IDispatch, (DWORD *)osf, (DWORD *)dex) == G_E_POINTER);
    CHECK(dex_get_id(dex, L"HostPing", 0u, (int32_t *)dex) == G_E_POINTER);
    CHECK(dex_mem_name(dex, 9, (WCHAR **)helper) == G_E_POINTER);

    /* Hardening: copied 4-slot header rejected on primary and all tearoff interfaces */
    uintptr_t copied_suh[4];
    memcpy(copied_suh, helper, sizeof(copied_suh));
    void *c_h   = (void *)&copied_suh[0];
    void *c_ows = (void *)&copied_suh[1];
    void *c_osf = (void *)&copied_suh[2];
    void *c_dex = (void *)&copied_suh[3];
    void *c_out = (void *)(uintptr_t)0x55u;
    UINT  c_u32 = 99u;
    DWORD c_dw1 = 99u, c_dw2 = 99u;
    int32_t c_id = 99;
    CHECK(h_qi(c_h, &G_IID_IUnknown, &c_out) == G_E_INVALIDARG && c_out == NULL);
    CHECK(h_addref(c_h) == 0u);
    CHECK(h_rel(c_h) == 0u);
    CHECK(h_gtic(c_h, &c_u32) == G_E_INVALIDARG);
    CHECK(h_rfbm(c_h) == G_E_INVALIDARG);
    CHECK(ows_set(c_ows, NULL) == G_E_INVALIDARG);
    CHECK(osf_get(c_osf, &G_IID_IDispatch, &c_dw1, &c_dw2) == G_E_INVALIDARG);
    CHECK(dex_get_id(c_dex, L"HostPing", 0u, &c_id) == G_E_INVALIDARG);
    CHECK(((fn_AddRef)dex_vtbl[1])(c_dex) == 0u);
    CHECK(((fn_Release)dex_vtbl[2])(c_dex) == 0u);

    /* Hardening: wrong tearoff offset passed to another interface's vtable method */
    CHECK(ows_set(helper, NULL) == G_E_INVALIDARG);
    CHECK(osf_get(ows, &G_IID_IDispatch, &c_dw1, &c_dw2) == G_E_INVALIDARG);
    CHECK(dex_get_id(osf, L"HostPing", 0u, &c_id) == G_E_INVALIDARG);

    /* Hardening: tampered live ShellUIHelper header rejected until restored */
    uintptr_t orig_suh_slot2 = ((uintptr_t *)helper)[2];
    ((uintptr_t *)helper)[2] = (uintptr_t)0xDEADBEEFu;
    CHECK(h_gtic(helper, &c_u32) == G_E_INVALIDARG);
    CHECK(ows_set(ows, NULL) == G_E_INVALIDARG);
    CHECK(dex_get_id(dex, L"HostPing", 0u, &c_id) == G_E_INVALIDARG);
    ((uintptr_t *)helper)[2] = orig_suh_slot2;

    /* Hardening: post-callback output revalidation when callback makes pvarRes PAGE_NOACCESS */
    BYTE *reval_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(reval_page != NULL);
    g_reval_protect_page = reval_page;
    CHECK(dex_inv_ex(dex, dispid, 0u, 1u, &dp, (G_VARIANT *)(void *)reval_page, NULL, NULL) == G_E_POINTER);
    CHECK(g_reval_protect_page == NULL);
    CHECK(VirtualFree(reval_page, 0u, MEM_RELEASE));

    /* Callback revalidation on external IDispatchEx: corrupt slot 8 to RW data */
    const void *bad_ext_vtbl[15];
    memcpy(bad_ext_vtbl, g_ext_vtbl, sizeof(bad_ext_vtbl));
    bad_ext_vtbl[8] = (const void *)(pages + 32); /* non-executable RW data */
    ext_dex.vtbl = bad_ext_vtbl;
    CHECK(dex_inv_ex(dex, dispid, 0u, 1u, &dp, &vr, NULL, NULL) == G_E_POINTER);
    ext_dex.vtbl = g_ext_vtbl;

    ((fn_Release)dex_vtbl[2])(dex);
    ((fn_Release)osf_vtbl[2])(osf);
    ((fn_Release)ows_vtbl[2])(ows);
    CHECK(h_rel(helper) == 0u);
    CHECK(site.refs == 1 && ext_dex.refs == 1);

    /* Hardening: stale released ShellUIHelper primary & tearoff pointers rejected */
    CHECK(h_gtic(helper, &c_u32) == G_E_INVALIDARG);
    CHECK(h_rfbm(helper) == G_E_INVALIDARG);
    CHECK(dex_get_id(dex, L"HostPing", 0u, &c_id) == G_E_INVALIDARG);
    CHECK(h_addref(helper) == 0u);
    CHECK(h_rel(helper) == 0u);

    /* Plain IDispatch-only external fallback (QI(IDispatchEx) -> E_NOINTERFACE) */
    GuestExternalDisp ext_plain = { g_ext_vtbl, 1, 0, 0, 0, -99, 0 };
    void *helper_plain = NULL;
    CHECK(pCreateHelper(&helper_plain, &G_IID_IDispatchEx, NULL, &ext_plain) == G_S_OK);
    CHECK(helper_plain != NULL && ext_plain.refs == 2);
    const void *const *hp_vtbl = *(const void *const *const *)helper_plain;
    int32_t p_id = -1;
    CHECK(((fn_Dex_GetDispID)hp_vtbl[7])(helper_plain, L"HostPing", 0u, &p_id) == G_S_OK);
    CHECK(p_id == 9 + G_EXT_DISPID_OFFSET);
    G_VARIANT vrp;
    memset(&vrp, 0, sizeof(vrp));
    CHECK(((fn_Dex_InvokeEx)hp_vtbl[8])(helper_plain, p_id, 0u, 1u, &dp, &vrp, NULL, NULL) == G_S_OK);
    CHECK(vrp.vt == G_VT_I2 && vrp.data0 == 99u && ext_plain.invoke_calls == 1);
    ((fn_Release)hp_vtbl[2])(helper_plain);
    CHECK(ext_plain.refs == 1);

    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(oleaut32));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shdocvw));
    puts("PASS zero_auto296");
    return 0;
}
