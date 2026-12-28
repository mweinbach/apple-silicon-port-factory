// Dynamic Win64 guest checks for verified retail x64 shlwapi.dll ordinal-only exports:
//   #288 IUnknown_CPContainerInvokeIndirect (RVA 0x7980)
//   #407 AssocMakeProgid                    (RVA 0x1eb00)
//   #409 AssocMakeApplicationByKeyW         (RVA 0x1e850)
//   #410 AssocMakeApplicationByKeyA         (RVA 0x1e790)
//   #546 IUnknown_DoContextMenuPopup        (RVA 0x226d0)
// All five match Wine 12 dlls/shlwapi/shlwapi.spec (-noname) and Microsoft x64 shlwapi.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_NO_ASSOCIATION  ((HRESULT)0x80070483u)
#define HR_NOCONNECTION    ((HRESULT)0x80040200u)

#define IPFL_USECALLBACK   0x00000001u
#define IPFL_USEDEFAULTS   0x00000002u
#define DISPATCH_METHOD_V  1u

#define ASSOCMAKEF_VERIFY  0x00000040u
#define ASSOCMAKEF_SUBST   0x00000400u
#define ASSOCF_BYEXENAME   0x00000002u
#define ASSOCSTR_COMMAND_V 1u

typedef struct {
    void *rgvarg;
    int32_t *rgdispidNamedArgs;
    uint32_t cArgs;
    uint32_t cNamedArgs;
} DISPPARAMS_RETAIL;

typedef struct {
    void *pUnk;
    uint32_t dwCookie;
    uint32_t pad;
} CONNECTDATA_RETAIL;

#pragma pack(push, 1)
typedef struct {
    uint32_t flags;
    int32_t dispid;
    const GUID *piid;
    uint32_t lcid;
    uint16_t wFlags;
    DISPPARAMS_RETAIL *pdispparams;
    void *pvarResult;
    void *pexcepinfo;
    uint32_t *puArgErr;
    void *Callback;
} SHINVOKEPARAMS_RETAIL;
#pragma pack(pop)

typedef struct {
    LPCWSTR pszVerb;
    LPCWSTR pszFriendlyName;
    uintptr_t reservedOrFlags;
    LPCWSTR pszApplication;
    LPCWSTR pszParams;
    uintptr_t reserved2;
} ASSOCVERB_RETAIL;

typedef struct {
    const ASSOCVERB_RETAIL *rgVerbs;
    uint32_t cVerbs;
    uint32_t iDefault;
} ASSOCSHELL_RETAIL;

typedef struct {
    uint32_t cbSize;
    uint32_t pad;
    LPCWSTR pszProgid;
    LPCWSTR pszFriendlyDocName;
    LPCWSTR pszDefaultIcon;
    const ASSOCSHELL_RETAIL *pVerbs;
    LPCWSTR pszExtensions;
} ASSOCPROGID_RETAIL;

_Static_assert(sizeof(SHINVOKEPARAMS_RETAIL) == 0x3e, "SHINVOKEPARAMS size");
_Static_assert(offsetof(SHINVOKEPARAMS_RETAIL, pdispparams) == 0x16, "pdispparams offset");
_Static_assert(offsetof(SHINVOKEPARAMS_RETAIL, Callback) == 0x36, "Callback offset");
_Static_assert(sizeof(ASSOCPROGID_RETAIL) == 0x30, "ASSOCPROGID size");
_Static_assert(sizeof(ASSOCSHELL_RETAIL) == 0x10, "ASSOCSHELL size");
_Static_assert(sizeof(ASSOCVERB_RETAIL) == 0x30, "ASSOCVERB size");
_Static_assert(sizeof(POINT) == 8, "POINT size");

typedef HRESULT (WINAPI *cp_invoke_indirect_fn)(void *, const GUID *, SHINVOKEPARAMS_RETAIL *);
typedef HRESULT (WINAPI *assoc_make_progid_fn)(DWORD, LPCWSTR, const ASSOCPROGID_RETAIL *, HKEY *);
typedef HRESULT (WINAPI *assoc_make_app_w_fn)(DWORD, HKEY, LPCWSTR);
typedef HRESULT (WINAPI *assoc_make_app_a_fn)(DWORD, HKEY, LPCSTR);
typedef HRESULT (WINAPI *do_cm_popup_fn)(void *, void *, UINT, POINT);
typedef HRESULT (WINAPI *assoc_query_str_w_fn)(DWORD, DWORD, LPCWSTR, LPCWSTR, LPWSTR, DWORD *);

typedef LONG (WINAPI *reg_open_w_fn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *reg_create_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_query_w_fn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_close_fn)(HKEY);
typedef LONG (WINAPI *reg_del_tree_w_fn)(HKEY, LPCWSTR);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(shlwapi, hidden) && !GetProcAddress(shlwapi, "#" #ord))

static const GUID kIidUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidDispatch =
    { 0x00020400, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidCpc =
    { 0xB196B284, 0xBAB4, 0x101A, { 0xB6, 0x9C, 0x00, 0xAA, 0x00, 0x34, 0x1D, 0x07 } };
static const GUID kIidCp =
    { 0xB196B286, 0xBAB4, 0x101A, { 0xB6, 0x9C, 0x00, 0xAA, 0x00, 0x34, 0x1D, 0x07 } };
static const GUID kIidEnumConn =
    { 0xB196B287, 0xBAB4, 0x101A, { 0xB6, 0x9C, 0x00, 0xAA, 0x00, 0x34, 0x1D, 0x07 } };
static const GUID kIidServiceProvider =
    { 0x6D5140C1, 0x7436, 0x11CE, { 0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA } };
static const GUID kIidContextMenuSite =
    { 0x0811AEBE, 0x0B87, 0x4C54, { 0x9E, 0x72, 0x54, 0x8C, 0xF6, 0x49, 0x01, 0x6B } };
static const GUID kIidCustomEvent =
    { 0x11223344, 0x5566, 0x7788, { 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01 } };
static const GUID kIidNull =
    { 0, 0, 0, { 0, 0, 0, 0, 0, 0, 0, 0 } };

static void wcat2(WCHAR *dst, LPCWSTR a, LPCWSTR b) {
    wcscpy(dst, a);
    wcscat(dst, b);
}

static void wcat3(WCHAR *dst, LPCWSTR a, LPCWSTR b, LPCWSTR c) {
    wcscpy(dst, a);
    wcscat(dst, b);
    wcscat(dst, c);
}

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

// ---- Guest COM mocks for #546 IUnknown_DoContextMenuPopup ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    int calls;
    void *last_cm;
    UINT last_flags;
    POINT last_pt;
    HRESULT ret_hr;
} GuestCms;

static HRESULT WINAPI cms_qi(void *self, const GUID *iid, void **out) {
    GuestCms *o = (GuestCms *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidContextMenuSite)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI cms_addref(void *self) { return (ULONG)++((GuestCms *)self)->refs; }
static ULONG WINAPI cms_release(void *self) { return (ULONG)--((GuestCms *)self)->refs; }
static HRESULT WINAPI cms_popup(void *self, void *cm, UINT flags, POINT pt) {
    GuestCms *o = (GuestCms *)self;
    o->calls++;
    o->last_cm = cm;
    o->last_flags = flags;
    o->last_pt = pt;
    return o->ret_hr;
}
static void *const kCmsVtbl[4] = {
    (void *)cms_qi, (void *)cms_addref, (void *)cms_release, (void *)cms_popup
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestCms *cms;
    int null_on_ok;
    HRESULT fail_hr;
} GuestSp;

static HRESULT WINAPI sp_qi(void *self, const GUID *iid, void **out) {
    GuestSp *o = (GuestSp *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidServiceProvider)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI sp_addref(void *self) { return (ULONG)++((GuestSp *)self)->refs; }
static ULONG WINAPI sp_release(void *self) { return (ULONG)--((GuestSp *)self)->refs; }
static HRESULT WINAPI sp_query_service(void *self, const GUID *sid, const GUID *iid, void **out) {
    GuestSp *o = (GuestSp *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (FAILED(o->fail_hr)) return o->fail_hr;
    if (!guid_eq(sid, &kIidContextMenuSite) || !guid_eq(iid, &kIidContextMenuSite)) {
        return E_NOINTERFACE;
    }
    if (o->null_on_ok) return S_OK;
    o->cms->refs++;
    *out = o->cms;
    return S_OK;
}
static void *const kSpVtbl[4] = {
    (void *)sp_qi, (void *)sp_addref, (void *)sp_release, (void *)sp_query_service
};

// ---- Guest COM mocks for #288 IUnknown_CPContainerInvokeIndirect ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    uint32_t id;
    int accept_custom;
    int invokes;
    int32_t last_dispid;
    uint32_t last_lcid;
    uint16_t last_wflags;
    int saw_nonnull_dp;
} GuestSink;

static HRESULT WINAPI sink_qi(void *self, const GUID *iid, void **out) {
    GuestSink *o = (GuestSink *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidDispatch) ||
        (o->accept_custom && guid_eq(iid, &kIidCustomEvent))) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI sink_addref(void *self) { return (ULONG)++((GuestSink *)self)->refs; }
static ULONG WINAPI sink_release(void *self) { return (ULONG)--((GuestSink *)self)->refs; }
static HRESULT WINAPI sink_notimpl(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI sink_invoke(
    void *self,
    int32_t dispid,
    const GUID *riid,
    uint32_t lcid,
    uint16_t wFlags,
    DISPPARAMS_RETAIL *pdp,
    void *pvar,
    void *pexcep,
    uint32_t *parg
) {
    GuestSink *o = (GuestSink *)self;
    if (!riid || !guid_eq(riid, &kIidNull) || pvar || pexcep || parg) {
        return E_INVALIDARG;
    }
    o->invokes++;
    o->last_dispid = dispid;
    o->last_lcid = lcid;
    o->last_wflags = wFlags;
    if (pdp && pdp->cArgs == 0 && pdp->cNamedArgs == 0) {
        o->saw_nonnull_dp = 1;
    }
    return S_OK;
}
static void *const kSinkVtbl[7] = {
    (void *)sink_qi, (void *)sink_addref, (void *)sink_release,
    (void *)sink_notimpl, (void *)sink_notimpl, (void *)sink_notimpl,
    (void *)sink_invoke
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestSink **sinks;
    uint32_t count;
    uint32_t pos;
} GuestEnum;

static HRESULT WINAPI enum_qi(void *self, const GUID *iid, void **out) {
    GuestEnum *o = (GuestEnum *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidEnumConn)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI enum_addref(void *self) { return (ULONG)++((GuestEnum *)self)->refs; }
static ULONG WINAPI enum_release(void *self) { return (ULONG)--((GuestEnum *)self)->refs; }
static HRESULT WINAPI enum_next(
    void *self, uint32_t celt, CONNECTDATA_RETAIL *rgcd, uint32_t *fetched
) {
    GuestEnum *o = (GuestEnum *)self;
    if (celt == 0 || o->pos >= o->count) {
        if (fetched) *fetched = 0;
        return S_FALSE;
    }
    GuestSink *s = o->sinks[o->pos++];
    s->refs++;
    rgcd->pUnk = s;
    rgcd->dwCookie = o->pos;
    rgcd->pad = 0;
    if (fetched) *fetched = 1;
    return S_OK;
}
static void *const kEnumVtbl[7] = {
    (void *)enum_qi, (void *)enum_addref, (void *)enum_release,
    (void *)enum_next, (void *)sink_notimpl, (void *)sink_notimpl, (void *)sink_notimpl
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestEnum enumerator;
} GuestCp;

static HRESULT WINAPI cp_qi(void *self, const GUID *iid, void **out) {
    GuestCp *o = (GuestCp *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidCp)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI cp_addref(void *self) { return (ULONG)++((GuestCp *)self)->refs; }
static ULONG WINAPI cp_release(void *self) { return (ULONG)--((GuestCp *)self)->refs; }
static HRESULT WINAPI cp_get_iid(void *self, GUID *out) {
    (void)self;
    *out = kIidCustomEvent;
    return S_OK;
}
static HRESULT WINAPI cp_enum(void *self, void **out) {
    GuestCp *o = (GuestCp *)self;
    o->enumerator.pos = 0;
    o->enumerator.refs++;
    *out = &o->enumerator;
    return S_OK;
}
static void *const kCpVtbl[8] = {
    (void *)cp_qi, (void *)cp_addref, (void *)cp_release,
    (void *)cp_get_iid, (void *)sink_notimpl, (void *)sink_notimpl,
    (void *)sink_notimpl, (void *)cp_enum
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestCp *cp;
} GuestCpc;

static HRESULT WINAPI cpc_qi(void *self, const GUID *iid, void **out) {
    GuestCpc *o = (GuestCpc *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidCpc)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI cpc_addref(void *self) { return (ULONG)++((GuestCpc *)self)->refs; }
static ULONG WINAPI cpc_release(void *self) { return (ULONG)--((GuestCpc *)self)->refs; }
static HRESULT WINAPI cpc_find(void *self, const GUID *iid, void **out) {
    GuestCpc *o = (GuestCpc *)self;
    *out = NULL;
    if (!guid_eq(iid, &kIidCustomEvent)) return HR_NOCONNECTION;
    o->cp->refs++;
    *out = o->cp;
    return S_OK;
}
static void *const kCpcVtbl[5] = {
    (void *)cpc_qi, (void *)cpc_addref, (void *)cpc_release,
    (void *)sink_notimpl, (void *)cpc_find
};

static uint32_t g_cb_log[8];
static int g_cb_count = 0;

static HRESULT WINAPI guest_invoke_callback(void *pdisp, SHINVOKEPARAMS_RETAIL *pinv) {
    GuestSink *s = (GuestSink *)pdisp;
    SHINVOKEPARAMS_RETAIL copy;
    memcpy(&copy, pinv, sizeof(copy));
    if (g_cb_count < 8) {
        g_cb_log[g_cb_count++] = s->id;
    }
    if (!copy.pdispparams) {
        return E_POINTER;
    }
    if (s->id == 1u) {
        copy.dispid = 701;
        memcpy(pinv, &copy, sizeof(copy));
        return S_OK;
    }
    if (s->id == 2u) {
        return S_FALSE;
    }
    if (s->id == 3u) {
        return E_ABORT;
    }
    return S_OK;
}

static int touch_file_w(LPCWSTR path) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    const char payload[] = "fixture";
    BOOL ok = WriteFile(h, payload, (DWORD)(sizeof(payload) - 1), &written, NULL);
    CloseHandle(h);
    return ok && written == (DWORD)(sizeof(payload) - 1);
}

static int read_reg_w(
    reg_open_w_fn p_open,
    reg_query_w_fn p_query,
    reg_close_fn p_close,
    HKEY root,
    LPCWSTR sub,
    WCHAR *buf,
    DWORD cap_chars,
    DWORD *out_type
) {
    HKEY hk = NULL;
    if (p_open(root, sub, 0, KEY_READ, &hk) != ERROR_SUCCESS) return 0;
    DWORD cb = cap_chars * (DWORD)sizeof(WCHAR);
    DWORD ty = 0;
    LONG st = p_query(hk, NULL, NULL, &ty, (LPBYTE)buf, &cb);
    p_close(hk);
    if (st != ERROR_SUCCESS) return 0;
    if (out_type) *out_type = ty;
    return 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(shlwapi && advapi32);
    CHECK(is_port_builtin(shlwapi) && is_port_builtin(advapi32));

    // Verify all 5 exports are strictly ordinal-only.
    SLOT(cp_invoke_indirect_fn, p_cp_invoke, 288, "IUnknown_CPContainerInvokeIndirect");
    SLOT(assoc_make_progid_fn, p_make_progid, 407, "AssocMakeProgid");
    SLOT(assoc_make_app_w_fn, p_make_app_w, 409, "AssocMakeApplicationByKeyW");
    SLOT(assoc_make_app_a_fn, p_make_app_a, 410, "AssocMakeApplicationByKeyA");
    SLOT(do_cm_popup_fn, p_cm_popup, 546, "IUnknown_DoContextMenuPopup");

    BIND(shlwapi, AssocQueryStringW, assoc_query_str_w_fn);
    BIND(advapi32, RegOpenKeyExW, reg_open_w_fn);
    BIND(advapi32, RegCreateKeyExW, reg_create_w_fn);
    BIND(advapi32, RegQueryValueExW, reg_query_w_fn);
    BIND(advapi32, RegSetValueExW, reg_set_w_fn);
    BIND(advapi32, RegCloseKey, reg_close_fn);
    BIND(advapi32, RegDeleteTreeW, reg_del_tree_w_fn);

    // =========================================================================
    // 1. #546 IUnknown_DoContextMenuPopup
    // =========================================================================
    {
        POINT pt = { -42, 137 };
        CHECK(p_cm_popup(NULL, NULL, 0, pt) == E_FAIL);
        CHECK(p_cm_popup((void *)1, NULL, 0, pt) == E_POINTER);

        GuestCms cms = { kCmsVtbl, 1, 0, NULL, 0, { 0, 0 }, S_OK };
        GuestSp sp = { kSpVtbl, 1, &cms, 0, S_OK };
        void *fake_cm = (void *)(uintptr_t)0x12345670u;

        CHECK(p_cm_popup(&sp, fake_cm, 0x0103u, pt) == S_OK);
        CHECK(cms.calls == 1 && cms.last_cm == fake_cm && cms.last_flags == 0x0103u);
        CHECK(cms.last_pt.x == -42 && cms.last_pt.y == 137);
        CHECK(cms.refs == 1 && sp.refs == 1);

        cms.ret_hr = E_ABORT;
        CHECK(p_cm_popup(&sp, fake_cm, 0x0002u, pt) == E_ABORT);
        CHECK(cms.calls == 2 && cms.refs == 1 && sp.refs == 1);

        GuestSp sp_null = { kSpVtbl, 1, &cms, 1, S_OK };
        CHECK(p_cm_popup(&sp_null, fake_cm, 0, pt) == E_NOINTERFACE);
        CHECK(sp_null.refs == 1);

        GuestSp sp_fail = { kSpVtbl, 1, &cms, 0, E_NOINTERFACE };
        CHECK(p_cm_popup(&sp_fail, fake_cm, 0, pt) == E_NOINTERFACE);
        CHECK(sp_fail.refs == 1);
    }

    // =========================================================================
    // 2. #288 IUnknown_CPContainerInvokeIndirect
    // =========================================================================
    {
        CHECK(p_cp_invoke(NULL, &kIidCustomEvent, NULL) == E_NOINTERFACE);

        GuestSink s1 = { kSinkVtbl, 1, 1, 1, 0, 0, 0, 0, 0 };
        GuestSink s2 = { kSinkVtbl, 1, 2, 0, 0, 0, 0, 0, 0 }; // IDispatch fallback
        GuestSink s3 = { kSinkVtbl, 1, 3, 1, 0, 0, 0, 0, 0 };
        GuestSink s4 = { kSinkVtbl, 1, 4, 1, 0, 0, 0, 0, 0 };
        GuestSink *sinks[4] = { &s1, &s2, &s3, &s4 };
        GuestCp cp = { kCpVtbl, 1, { kEnumVtbl, 1, sinks, 4, 0 } };
        GuestCpc cpc = { kCpcVtbl, 1, &cp };

        CHECK(p_cp_invoke(&cpc, NULL, NULL) == E_POINTER);

        BYTE odd_inv[1 + sizeof(SHINVOKEPARAMS_RETAIL) + 1];
        memset(odd_inv, 0xaa, sizeof(odd_inv));
        SHINVOKEPARAMS_RETAIL init_p;
        memset(&init_p, 0, sizeof(init_p));
        init_p.flags = IPFL_USEDEFAULTS;
        init_p.dispid = 55;
        init_p.piid = (const GUID *)(uintptr_t)0xdeadbeefu;
        init_p.lcid = 99u;
        init_p.wFlags = 0u;
        init_p.pdispparams = NULL;
        init_p.pvarResult = (void *)(uintptr_t)0x1111u;
        init_p.pexcepinfo = (void *)(uintptr_t)0x2222u;
        init_p.puArgErr = (uint32_t *)(uintptr_t)0x3333u;
        init_p.Callback = (void *)guest_invoke_callback;
        memcpy(odd_inv + 1, &init_p, sizeof(init_p));

        SHINVOKEPARAMS_RETAIL *pinv = (SHINVOKEPARAMS_RETAIL *)(void *)(odd_inv + 1);
        CHECK(p_cp_invoke(&cpc, &kIidUnknown, pinv) == HR_NOCONNECTION);

        // IPFL_USEDEFAULTS without IPFL_USECALLBACK: clears callback, invokes all 4 sinks.
        g_cb_count = 0;
        CHECK(p_cp_invoke(&cpc, &kIidCustomEvent, pinv) == S_OK);
        SHINVOKEPARAMS_RETAIL after;
        memcpy(&after, odd_inv + 1, sizeof(after));
        CHECK(after.Callback == NULL);
        CHECK(after.piid && guid_eq(after.piid, &kIidNull));
        CHECK(after.lcid == 0u && after.wFlags == DISPATCH_METHOD_V);
        CHECK(after.pdispparams == NULL && after.pvarResult == NULL);
        CHECK(after.pexcepinfo == NULL && after.puArgErr == NULL);
        CHECK(g_cb_count == 0);
        for (int i = 0; i < 4; ++i) {
            CHECK(sinks[i]->invokes == 1 && sinks[i]->last_dispid == 55);
            CHECK(sinks[i]->last_wflags == DISPATCH_METHOD_V && sinks[i]->saw_nonnull_dp == 1);
            CHECK(sinks[i]->refs == 1);
        }
        CHECK(cp.refs == 1 && cp.enumerator.refs == 1 && cpc.refs == 1);

        // IPFL_USECALLBACK | IPFL_USEDEFAULTS: s1 mutates dispid->701, s2 skipped, s3 aborts.
        memset(&init_p, 0, sizeof(init_p));
        init_p.flags = IPFL_USECALLBACK | IPFL_USEDEFAULTS;
        init_p.dispid = 99;
        init_p.Callback = (void *)guest_invoke_callback;
        memcpy(odd_inv + 1, &init_p, sizeof(init_p));
        CHECK(p_cp_invoke(&cpc, &kIidCustomEvent, pinv) == S_OK);
        memcpy(&after, odd_inv + 1, sizeof(after));
        CHECK(after.pdispparams == NULL);
        CHECK(g_cb_count == 3 && g_cb_log[0] == 1u && g_cb_log[1] == 2u && g_cb_log[2] == 3u);
        CHECK(s1.invokes == 2 && s1.last_dispid == 701);
        CHECK(s2.invokes == 1 && s3.invokes == 1 && s4.invokes == 1);
        CHECK(odd_inv[0] == 0xaa && odd_inv[sizeof(odd_inv) - 1] == 0xaa);
        CHECK(cp.refs == 1 && cp.enumerator.refs == 1 && cpc.refs == 1);
        for (int i = 0; i < 4; ++i) {
            CHECK(sinks[i]->refs == 1);
        }
    }

    // =========================================================================
    // 3. #407 AssocMakeProgid, #409 AssocMakeApplicationByKeyW, #410 ...ByKeyA
    // =========================================================================
    {
        WCHAR tmp[MAX_PATH];
        DWORD n = GetTempPathW(MAX_PATH, tmp);
        CHECK(n > 0 && n < MAX_PATH - 64);

        WCHAR root_dir[MAX_PATH];
        WCHAR apps_dir[MAX_PATH];
        WCHAR app_path[MAX_PATH];
        WCHAR other_path[MAX_PATH];
        WCHAR noext_path[MAX_PATH];
        WCHAR missing_path[MAX_PATH];
        wcat2(root_dir, tmp, L"RetailAssocGuest");
        wcat2(apps_dir, root_dir, L"\\My Apps");
        wcat2(app_path, apps_dir, L"\\RetailApp.exe");
        wcat2(other_path, root_dir, L"\\RetailOther.exe");
        wcat2(noext_path, root_dir, L"\\RetailNoExt");
        wcat2(missing_path, root_dir, L"\\MissingTool.exe");

        CreateDirectoryW(root_dir, NULL);
        CreateDirectoryW(apps_dir, NULL);
        CHECK(touch_file_w(app_path));
        CHECK(touch_file_w(other_path));
        CHECK(touch_file_w(noext_path));

        // Negative #407 validation checks.
        ASSOCPROGID_RETAIL bad = { 16, 0, L"GuestRetail.Doc", NULL, NULL, NULL, NULL };
        CHECK(p_make_progid(0, NULL, &bad, NULL) == E_INVALIDARG);
        CHECK(p_make_progid(0, app_path, NULL, NULL) == E_INVALIDARG);
        CHECK(p_make_progid(0, app_path, &bad, NULL) == E_INVALIDARG);
        CHECK(p_make_progid(0, app_path, (const ASSOCPROGID_RETAIL *)(uintptr_t)1, NULL) == E_POINTER);

        ASSOCPROGID_RETAIL vonly = {
            (uint32_t)sizeof(ASSOCPROGID_RETAIL), 0, L"GuestRetail.Doc", NULL, NULL, NULL, NULL
        };
        CHECK(p_make_progid(ASSOCMAKEF_VERIFY, missing_path, &vonly, NULL) == E_INVALIDARG);

        // Seed stale ddeexec under shell\open to verify cleanup.
        HKEY hk_stale = NULL;
        CHECK(p_RegCreateKeyExW(
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc\\shell\\open\\ddeexec",
            0, NULL, 0, KEY_WRITE, NULL, &hk_stale, NULL) == ERROR_SUCCESS);
        const WCHAR stale_val[] = L"stale";
        CHECK(p_RegSetValueExW(
            hk_stale, NULL, 0, REG_SZ, (const BYTE *)stale_val, (DWORD)sizeof(stale_val)) == ERROR_SUCCESS);
        p_RegCloseKey(hk_stale);

        // Positive #407 with odd-aligned structs, 48-byte ASSOCVERB, VERIFY, and extensions.
        ASSOCVERB_RETAIL verbs[3] = {
            { L"open", NULL, 0, NULL, NULL, 0 },
            { L"edit", L"&Edit Guest", 0, NULL, L"/edit \"%1\"", 0 },
            { L"print", NULL, 0, other_path, L"/p \"%1\"", 0 },
        };
        BYTE odd_shell[1 + sizeof(ASSOCSHELL_RETAIL) + 1];
        memset(odd_shell, 0xbb, sizeof(odd_shell));
        ASSOCSHELL_RETAIL shell_v = { verbs, 3u, 1u };
        memcpy(odd_shell + 1, &shell_v, sizeof(shell_v));

        const WCHAR exts[] = L".gxa\0.gxb\0";
        BYTE odd_spec[1 + sizeof(ASSOCPROGID_RETAIL) + 1];
        memset(odd_spec, 0xcc, sizeof(odd_spec));
        ASSOCPROGID_RETAIL spec_v = {
            (uint32_t)sizeof(ASSOCPROGID_RETAIL),
            0,
            L"GuestRetail.Doc",
            L"Guest Retail Document",
            L"C:\\Icons\\guest.ico,0",
            (const ASSOCSHELL_RETAIL *)(const void *)(odd_shell + 1),
            exts,
        };
        memcpy(odd_spec + 1, &spec_v, sizeof(spec_v));

        BYTE odd_hkey[1 + sizeof(HKEY) + 1];
        memset(odd_hkey, 0xdd, sizeof(odd_hkey));
        CHECK(p_make_progid(
            ASSOCMAKEF_VERIFY,
            app_path,
            (const ASSOCPROGID_RETAIL *)(const void *)(odd_spec + 1),
            (HKEY *)(void *)(odd_hkey + 1)) == S_OK);
        HKEY hk_progid = NULL;
        memcpy(&hk_progid, odd_hkey + 1, sizeof(hk_progid));
        CHECK(hk_progid != NULL);
        CHECK(odd_shell[0] == 0xbb && odd_shell[sizeof(odd_shell) - 1] == 0xbb);
        CHECK(odd_spec[0] == 0xcc && odd_spec[sizeof(odd_spec) - 1] == 0xcc);
        CHECK(odd_hkey[0] == 0xdd && odd_hkey[sizeof(odd_hkey) - 1] == 0xdd);

        WCHAR val[512];
        DWORD ty = 0;
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc", val, 512, &ty));
        CHECK(ty == REG_SZ && wcscmp(val, L"Guest Retail Document") == 0);
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc\\DefaultIcon", val, 512, &ty));
        CHECK(ty == REG_SZ && wcscmp(val, L"C:\\Icons\\guest.ico,0") == 0);
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc\\shell", val, 512, &ty));
        CHECK(wcscmp(val, L"edit") == 0);
        CHECK(!read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc\\shell\\open\\ddeexec", val, 512, &ty));

        WCHAR expected_open[512];
        wcat3(expected_open, L"\"", app_path, L"\" \"%1\"");
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc\\shell\\open\\command", val, 512, &ty));
        CHECK(ty == REG_SZ && wcscmp(val, expected_open) == 0);

        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\.gxa", val, 512, &ty));
        CHECK(wcscmp(val, L"GuestRetail.Doc") == 0);
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\.gxb", val, 512, &ty));
        CHECK(wcscmp(val, L"GuestRetail.Doc") == 0);

        // Positive #407 with ASSOCMAKEF_SUBST -> %USERPROFILE% + REG_EXPAND_SZ.
        CHECK(SetEnvironmentVariableW(L"USERPROFILE", root_dir));
        ASSOCVERB_RETAIL sverb = { L"open", NULL, 0, NULL, NULL, 0 };
        ASSOCSHELL_RETAIL sshell = { &sverb, 1u, 0u };
        ASSOCPROGID_RETAIL sspec = {
            (uint32_t)sizeof(ASSOCPROGID_RETAIL), 0, L"GuestRetail.Subst", NULL, NULL, &sshell, NULL
        };
        CHECK(p_make_progid(ASSOCMAKEF_SUBST, app_path, &sspec, NULL) == S_OK);
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Subst\\shell\\open\\command", val, 512, &ty));
        CHECK(ty == REG_EXPAND_SZ && wcscmp(val, L"\"%USERPROFILE%\\My Apps\\RetailApp.exe\" \"%1\"") == 0);

        // Positive #409 AssocMakeApplicationByKeyW(0, hk_progid, NULL):
        // Copies `open` and `edit`, skips `print`, copies shell default "edit".
        CHECK(p_make_app_w(0, hk_progid, NULL) == S_OK);
        DWORD cch = 512;
        CHECK(p_AssocQueryStringW(
            ASSOCF_BYEXENAME, ASSOCSTR_COMMAND_V, L"RetailApp.exe", L"open", val, &cch) == S_OK);
        CHECK(wcscmp(val, expected_open) == 0);
        cch = 512;
        CHECK(p_AssocQueryStringW(
            ASSOCF_BYEXENAME, ASSOCSTR_COMMAND_V, L"RetailApp.exe", L"edit", val, &cch) == S_OK);
        cch = 512;
        CHECK(FAILED(p_AssocQueryStringW(
            ASSOCF_BYEXENAME, ASSOCSTR_COMMAND_V, L"RetailApp.exe", L"print", val, &cch)));
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_LOCAL_MACHINE, L"Software\\Classes\\Applications\\RetailApp.exe\\shell", val, 512, &ty));
        CHECK(wcscmp(val, L"edit") == 0);
        // Second call sees existing registration and returns S_FALSE.
        CHECK(p_make_app_w(0, hk_progid, NULL) == S_FALSE);
        p_RegCloseKey(hk_progid);

        // Positive #410 AssocMakeApplicationByKeyA with odd-aligned ANSI verb + extensionless exe.
        HKEY hk_noext = NULL;
        CHECK(p_RegCreateKeyExW(
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.NoExt",
            0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &hk_noext, NULL) == ERROR_SUCCESS);
        HKEY hk_view = NULL;
        CHECK(p_RegCreateKeyExW(
            hk_noext, L"shell\\view\\command",
            0, NULL, 0, KEY_WRITE, NULL, &hk_view, NULL) == ERROR_SUCCESS);
        WCHAR noext_cmd[512];
        wcat3(noext_cmd, L"\"", noext_path, L"\" /v %1");
        CHECK(p_RegSetValueExW(
            hk_view, NULL, 0, REG_SZ, (const BYTE *)noext_cmd,
            (DWORD)((wcslen(noext_cmd) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
        p_RegCloseKey(hk_view);

        BYTE odd_verb[1 + 5 + 1];
        memset(odd_verb, 0xee, sizeof(odd_verb));
        memcpy(odd_verb + 1, "view", 5);
        CHECK(p_make_app_a(0, hk_noext, (LPCSTR)(odd_verb + 1)) == S_OK);
        CHECK(read_reg_w(p_RegOpenKeyExW, p_RegQueryValueExW, p_RegCloseKey,
            HKEY_LOCAL_MACHINE, L"Software\\Classes\\Applications\\RetailNoExt.exe\\shell\\view\\command",
            val, 512, &ty));
        CHECK(wcscmp(val, noext_cmd) == 0);

        // Negative #409/#410 checks: NULL key, bad pointer, "%1" command.
        CHECK(p_make_app_w(0, NULL, NULL) == HR_NO_ASSOCIATION);
        CHECK(p_make_app_a(0, NULL, NULL) == HR_NO_ASSOCIATION);
        CHECK(p_make_app_w(0, hk_noext, (LPCWSTR)(uintptr_t)1) == E_POINTER);
        CHECK(p_make_app_a(0, hk_noext, (LPCSTR)(uintptr_t)1) == E_POINTER);
        p_RegCloseKey(hk_noext);

        HKEY hk_pct1 = NULL;
        HKEY hk_pct1_cmd = NULL;
        CHECK(p_RegCreateKeyExW(
            HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Pct1",
            0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &hk_pct1, NULL) == ERROR_SUCCESS);
        CHECK(p_RegCreateKeyExW(
            hk_pct1, L"shell\\open\\command",
            0, NULL, 0, KEY_WRITE, NULL, &hk_pct1_cmd, NULL) == ERROR_SUCCESS);
        const WCHAR pct1_val[] = L"\"%1\" %*";
        CHECK(p_RegSetValueExW(
            hk_pct1_cmd, NULL, 0, REG_SZ, (const BYTE *)pct1_val, (DWORD)sizeof(pct1_val)) == ERROR_SUCCESS);
        p_RegCloseKey(hk_pct1_cmd);
        CHECK(p_make_app_w(0, hk_pct1, NULL) == HR_NO_ASSOCIATION);
        p_RegCloseKey(hk_pct1);

        // Cleanup guest registry and temp files.
        p_RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Doc");
        p_RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Subst");
        p_RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.NoExt");
        p_RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\GuestRetail.Pct1");
        p_RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\.gxa");
        p_RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\.gxb");
        p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, L"Software\\Classes\\Applications\\RetailApp.exe");
        p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, L"Software\\Classes\\Applications\\RetailNoExt.exe");
        DeleteFileW(app_path);
        DeleteFileW(other_path);
        DeleteFileW(noext_path);
        RemoveDirectoryW(apps_dir);
        RemoveDirectoryW(root_dir);
    }

    puts("PASS zero_shlwapi_retail");
    return 0;
}
