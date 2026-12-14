// Dynamic Win64 guest checks for windows.storage.dll Wine 12 exceptions:
// GetUserChoiceForUrl (Wine #8), SHCoCreateInstanceWorker, SHCreateAssocHandler.
// Verified against Windows x64 windows.storage.dll static ABI/behavior.
#undef _WIN32_WINNT
#include "check.h"

#define HR_REGDB_E_CLASSNOTREG   ((HRESULT)0x80040154L)
#define HR_CO_E_CLASSSTRING      ((HRESULT)0x800401F3L)
#define HR_CLASS_E_NOAGGREGATION ((HRESULT)0x80040110L)
#define HR_ACCESS_DENIED         ((HRESULT)0x80070005L)
#define HR_NO_ASSOCIATION        ((HRESULT)0x80070483L)

#define CLSCTX_INPROC_VAL        1u
#define CLSCTX_LOCAL_VAL         4u
#define REGCLS_MULTI_VAL         1u

typedef void *HSTRING_VAL;

typedef HRESULT (WINAPI *pfn_get_user_choice)(LPCWSTR, LPCWSTR, LPWSTR *);
typedef HRESULT (WINAPI *pfn_sh_cocreate_worker)(
    LPCWSTR, const GUID *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_sh_create_assoc_handler)(UINT, LPCWSTR, LPCWSTR, void **);

typedef HRESULT (WINAPI *pfn_co_init_ex)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit)(void);
typedef HRESULT (WINAPI *pfn_co_reg_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class)(DWORD);
typedef void    (WINAPI *pfn_co_task_free)(void *);

typedef HRESULT (WINAPI *pfn_win_create_str)(LPCWSTR, UINT32, HSTRING_VAL *);
typedef HRESULT (WINAPI *pfn_win_delete_str)(HSTRING_VAL);
typedef LPCWSTR (WINAPI *pfn_win_raw_buf)(HSTRING_VAL, UINT32 *);

typedef void *  (WINAPI *pfn_sh_simple_pidl)(LPCWSTR);
typedef void    (WINAPI *pfn_il_free)(void *);
typedef HRESULT (WINAPI *pfn_sh_create_data_obj)(
    const void *, UINT, const void *const *, void *, const GUID *, void **);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_delete_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_clsid_desktop = {
    0x00021400u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishellfolder = {
    0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_idataobject = {
    0x0000010Eu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iassochandler = {
    0xF04061ACu, 0x1659u, 0x4A3Fu, {0xA9, 0x54, 0x77, 0x5A, 0xA5, 0x7F, 0xC0, 0x83}};
static const GUID k_iid_iexecutecommand = {
    0x7F9185B0u, 0xCB92u, 0x43C5u, {0x80, 0xA9, 0x92, 0x27, 0x7A, 0x4F, 0x7B, 0x54}};
static const GUID k_iid_iobjectwithselection = {
    0x1C9CD5BBu, 0x98E9u, 0x4491u, {0xA6, 0x0F, 0x31, 0xAA, 0xCC, 0x72, 0xB8, 0x3C}};

static const GUID k_clsid_broker = {
    0x3480A401u, 0xBDE9u, 0x4407u, {0xBC, 0x02, 0x79, 0x8A, 0x86, 0x6A, 0xC0, 0x51}};
static const GUID k_iid_broker = {
    0x0F4ACCB1u, 0xD8F9u, 0x4011u, {0xBA, 0x37, 0x25, 0x57, 0x92, 0x5A, 0x78, 0xCF}};
static const GUID k_sid_statics = {
    0x9089C807u, 0xD432u, 0x4025u, {0xB7, 0xAB, 0x62, 0x2B, 0x7A, 0x25, 0x3E, 0xB3}};
static const GUID k_iid_statics = {
    0x5CB6A5E8u, 0xDFA2u, 0x599Cu, {0xBB, 0xCB, 0x5C, 0xDF, 0xB4, 0x01, 0x64, 0x9F}};
static const GUID k_clsid_defaults = {
    0x4E29E41Bu, 0xD022u, 0x4D7Du, {0x9A, 0xDE, 0xE4, 0x23, 0x52, 0xC2, 0x3D, 0xD6}};
static const GUID k_iid_defaults = {
    0x7BD0775Au, 0x6B34u, 0x4A94u, {0x94, 0x65, 0x81, 0x96, 0x3C, 0x09, 0xD4, 0xBA}};

static const GUID k_clsid_guest_exec = {
    0x91B2C3D4u, 0x4E5Fu, 0x4A1Bu, {0x8C, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77}};
static const WCHAR k_clsid_guest_exec_str[] = L"{91B2C3D4-4E5F-4A1B-8C11-223344556677}";

static pfn_win_create_str g_win_create_str = NULL;
static pfn_win_delete_str g_win_delete_str = NULL;
static pfn_win_raw_buf g_win_raw_buf = NULL;
static pfn_reg_create_w g_reg_create_w = NULL;
static pfn_reg_set_w g_reg_set_w = NULL;
static pfn_reg_delete_tree_w g_reg_delete_tree_w = NULL;
static pfn_reg_close g_reg_close = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

// --- Guest COM interfaces for GetUserChoiceForUrl ---

typedef struct {
    const WCHAR *host;
    const WCHAR *progid;
    DWORD state;
    BYTE is_default;
} url_candidate;

typedef struct {
    int null_vector;
    int bad_slot15;
    UINT count;
    url_candidate items[3];
    const WCHAR *expected_url;
    const WCHAR *expected_sid;
} url_scenario;

static url_scenario g_sc;
static LONG g_live_objs = 0;
static DWORD g_non_exec_data = 0xDEADBEEFu;

typedef struct {
    void **vtbl;
    LONG refs;
    UINT count;
    HSTRING_VAL hosts[3];
    HSTRING_VAL progids[3];
} guest_vec;

static HRESULT WINAPI gv_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&((guest_vec *)self)->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gv_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_vec *)self)->refs);
}

static ULONG WINAPI gv_release(void *self) {
    guest_vec *v = (guest_vec *)self;
    LONG r = InterlockedDecrement(&v->refs);
    if (r == 0) {
        for (UINT i = 0; i < v->count; i++) {
            if (v->hosts[i]) g_win_delete_str(v->hosts[i]);
            if (v->progids[i]) g_win_delete_str(v->progids[i]);
        }
        HeapFree(GetProcessHeap(), 0, v);
        InterlockedDecrement(&g_live_objs);
    }
    return (ULONG)r;
}

static HRESULT WINAPI gv_get_at(void *self, UINT idx, HSTRING_VAL pair[2]) {
    guest_vec *v = (guest_vec *)self;
    if (!pair || idx >= v->count) return E_INVALIDARG;
    pair[0] = v->hosts[idx];
    pair[1] = v->progids[idx];
    return S_OK;
}

static HRESULT WINAPI gv_get_size(void *self, UINT *out) {
    guest_vec *v = (guest_vec *)self;
    if (!out) return E_POINTER;
    *out = v->count;
    return S_OK;
}

static void *g_vec_vtbl[8] = {
    (void *)gv_qi,
    (void *)gv_addref,
    (void *)gv_release,
    NULL,
    NULL,
    NULL,
    (void *)gv_get_at,
    (void *)gv_get_size,
};

static guest_vec *make_guest_vec(void) {
    guest_vec *v = (guest_vec *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(guest_vec));
    if (!v) return NULL;
    v->vtbl = g_vec_vtbl;
    v->refs = 1;
    v->count = g_sc.count;
    for (UINT i = 0; i < g_sc.count; i++) {
        g_win_create_str(g_sc.items[i].host, (UINT32)wcslen(g_sc.items[i].host), &v->hosts[i]);
        g_win_create_str(g_sc.items[i].progid, (UINT32)wcslen(g_sc.items[i].progid), &v->progids[i]);
    }
    InterlockedIncrement(&g_live_objs);
    return v;
}

typedef struct {
    void **vtbl;
    LONG refs;
} guest_simple_obj;

static HRESULT WINAPI gs_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_statics)) {
        InterlockedIncrement(&((guest_simple_obj *)self)->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gso_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_simple_obj *)self)->refs);
}

static ULONG WINAPI gso_release(void *self) {
    guest_simple_obj *o = (guest_simple_obj *)self;
    LONG r = InterlockedDecrement(&o->refs);
    if (r == 0) {
        HeapFree(GetProcessHeap(), 0, o);
        InterlockedDecrement(&g_live_objs);
    }
    return (ULONG)r;
}

static HRESULT WINAPI gs_find(void *self, HSTRING_VAL h_url, HSTRING_VAL h_sid, void **out_vec) {
    (void)self;
    if (!out_vec) return E_POINTER;
    *out_vec = NULL;
    LPCWSTR url = g_win_raw_buf(h_url, NULL);
    if (!url || wcscmp(url, g_sc.expected_url) != 0) return E_INVALIDARG;
    if (g_sc.expected_sid) {
        LPCWSTR sid = g_win_raw_buf(h_sid, NULL);
        if (!sid || wcscmp(sid, g_sc.expected_sid) != 0) return E_INVALIDARG;
    } else if (h_sid != NULL) {
        return E_INVALIDARG;
    }
    if (g_sc.null_vector) return S_OK;
    *out_vec = make_guest_vec();
    return *out_vec ? S_OK : E_OUTOFMEMORY;
}

static HRESULT WINAPI gs_is_default(void *self, HSTRING_VAL h_prog, HSTRING_VAL h_url, BYTE *out) {
    (void)self;
    if (!out) return E_POINTER;
    *out = 0;
    LPCWSTR prog = g_win_raw_buf(h_prog, NULL);
    LPCWSTR url = g_win_raw_buf(h_url, NULL);
    if (!prog || !url || wcscmp(url, g_sc.expected_url) != 0) return E_INVALIDARG;
    for (UINT i = 0; i < g_sc.count; i++) {
        if (wcscmp(g_sc.items[i].progid, prog) == 0) {
            *out = g_sc.items[i].is_default;
            break;
        }
    }
    return S_OK;
}

static void *g_statics_vtbl[16] = {
    (void *)gs_qi, (void *)gso_addref, (void *)gso_release,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
    (void *)gs_find,
    (void *)gs_is_default,
};

static void *g_statics_bad_vtbl[16] = {
    (void *)gs_qi, (void *)gso_addref, (void *)gso_release,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
    (void *)gs_find,
    (void *)&g_non_exec_data,
};

static HRESULT WINAPI gb_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_broker)) {
        InterlockedIncrement(&((guest_simple_obj *)self)->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static HRESULT WINAPI gb_get_service(void *self, const GUID *sid, const GUID *iid, void **out) {
    (void)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (!guid_eq(sid, &k_sid_statics) || !guid_eq(iid, &k_iid_statics)) return E_NOINTERFACE;
    guest_simple_obj *s = (guest_simple_obj *)HeapAlloc(
        GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(guest_simple_obj));
    if (!s) return E_OUTOFMEMORY;
    s->vtbl = g_sc.bad_slot15 ? g_statics_bad_vtbl : g_statics_vtbl;
    s->refs = 1;
    InterlockedIncrement(&g_live_objs);
    *out = s;
    return S_OK;
}

static void *g_broker_vtbl[4] = {
    (void *)gb_qi, (void *)gso_addref, (void *)gso_release, (void *)gb_get_service,
};

static HRESULT WINAPI gd_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_defaults)) {
        InterlockedIncrement(&((guest_simple_obj *)self)->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static HRESULT WINAPI gd_query(void *self, LPCWSTR prog, LPCWSTR host, DWORD *state) {
    (void)self;
    if (!prog || !host || !state) return E_POINTER;
    for (UINT i = 0; i < g_sc.count; i++) {
        if (wcscmp(g_sc.items[i].progid, prog) == 0 && wcscmp(g_sc.items[i].host, host) == 0) {
            *state = g_sc.items[i].state;
            break;
        }
    }
    return S_OK;
}

static void *g_defaults_vtbl[4] = {
    (void *)gd_qi, (void *)gso_addref, (void *)gso_release, (void *)gd_query,
};

// --- Guest IExecuteCommand + IObjectWithSelection for DelegateExecute ---

static LONG g_exec_hits = 0;

typedef struct {
    void **vtbl;
    LONG refs;
    DWORD selected_count;
} guest_exec_cmd;

static HRESULT WINAPI ge_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(riid, &k_iid_iunknown) ||
        guid_eq(riid, &k_iid_iexecutecommand) ||
        guid_eq(riid, &k_iid_iobjectwithselection)) {
        InterlockedIncrement(&((guest_exec_cmd *)self)->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI ge_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_exec_cmd *)self)->refs);
}

static ULONG WINAPI ge_release(void *self) {
    guest_exec_cmd *e = (guest_exec_cmd *)self;
    LONG r = InterlockedDecrement(&e->refs);
    if (r == 0) {
        HeapFree(GetProcessHeap(), 0, e);
        InterlockedDecrement(&g_live_objs);
    }
    return (ULONG)r;
}

static HRESULT WINAPI ge_set_selection(void *self, void *items) {
    guest_exec_cmd *e = (guest_exec_cmd *)self;
    if (!items) return E_INVALIDARG;
    typedef HRESULT (WINAPI *pfn_get_count)(void *, DWORD *);
    void **vt = *(void ***)items;
    DWORD cnt = 0;
    HRESULT hr = ((pfn_get_count)vt[7])(items, &cnt);
    if (FAILED(hr)) return hr;
    e->selected_count = cnt;
    return S_OK;
}

static HRESULT WINAPI ge_execute(void *self) {
    guest_exec_cmd *e = (guest_exec_cmd *)self;
    if (e->selected_count == 0) return E_FAIL;
    InterlockedIncrement(&g_exec_hits);
    return S_OK;
}

static void *g_exec_vtbl[10] = {
    (void *)ge_qi, (void *)ge_addref, (void *)ge_release,
    (void *)ge_set_selection, NULL, NULL, NULL, NULL, NULL,
    (void *)ge_execute,
};

// --- Shared guest IClassFactory ---

typedef struct {
    void **vtbl;
    LONG refs;
    int kind; // 0=broker, 1=defaults, 2=exec
} guest_factory;

static HRESULT WINAPI gf_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        InterlockedIncrement(&((guest_factory *)self)->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_factory *)self)->refs);
}

static ULONG WINAPI gf_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_factory *)self)->refs);
}

static HRESULT WINAPI gf_create(void *self, void *outer, const GUID *riid, void **out) {
    guest_factory *f = (guest_factory *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (outer) return HR_CLASS_E_NOAGGREGATION;
    if (f->kind == 0) {
        if (!guid_eq(riid, &k_iid_broker) && !guid_eq(riid, &k_iid_iunknown)) return E_NOINTERFACE;
        guest_simple_obj *b = (guest_simple_obj *)HeapAlloc(
            GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(guest_simple_obj));
        if (!b) return E_OUTOFMEMORY;
        b->vtbl = g_broker_vtbl;
        b->refs = 1;
        InterlockedIncrement(&g_live_objs);
        *out = b;
        return S_OK;
    }
    if (f->kind == 1) {
        if (!guid_eq(riid, &k_iid_defaults) && !guid_eq(riid, &k_iid_iunknown)) return E_NOINTERFACE;
        guest_simple_obj *d = (guest_simple_obj *)HeapAlloc(
            GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(guest_simple_obj));
        if (!d) return E_OUTOFMEMORY;
        d->vtbl = g_defaults_vtbl;
        d->refs = 1;
        InterlockedIncrement(&g_live_objs);
        *out = d;
        return S_OK;
    }
    if (!guid_eq(riid, &k_iid_iexecutecommand) && !guid_eq(riid, &k_iid_iunknown)) {
        return E_NOINTERFACE;
    }
    guest_exec_cmd *e = (guest_exec_cmd *)HeapAlloc(
        GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(guest_exec_cmd));
    if (!e) return E_OUTOFMEMORY;
    e->vtbl = g_exec_vtbl;
    e->refs = 1;
    InterlockedIncrement(&g_live_objs);
    *out = e;
    return S_OK;
}

static HRESULT WINAPI gf_lock(void *self, BOOL lock) {
    (void)self; (void)lock;
    return S_OK;
}

static void *g_factory_vtbl[5] = {
    (void *)gf_qi, (void *)gf_addref, (void *)gf_release, (void *)gf_create, (void *)gf_lock,
};

// --- Helper utilities for guest registry and temp files ---

static void append_w(WCHAR *dst, size_t cap, const WCHAR *src) {
    size_t n = wcslen(dst);
    size_t m = wcslen(src);
    if (n + m + 1 <= cap) {
        memcpy(dst + n, src, (m + 1) * sizeof(WCHAR));
    }
}

static void append_u32_w(WCHAR *dst, size_t cap, DWORD v) {
    WCHAR tmp[16];
    int k = 0;
    if (v == 0) {
        tmp[k++] = L'0';
    } else {
        while (v > 0 && k < 15) {
            tmp[k++] = (WCHAR)(L'0' + (v % 10));
            v /= 10;
        }
    }
    WCHAR rev[16];
    for (int i = 0; i < k; i++) rev[i] = tmp[k - 1 - i];
    rev[k] = 0;
    append_w(dst, cap, rev);
}

static int reg_set_sz(HKEY root, const WCHAR *sub, const WCHAR *name, const WCHAR *val) {
    HKEY h = NULL;
    if (g_reg_create_w(root, sub, 0, NULL, 0, KEY_READ | KEY_SET_VALUE, NULL, &h, NULL) != 0) {
        return 0;
    }
    DWORD bytes = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    LONG rc = g_reg_set_w(h, name, 0, REG_SZ, (const BYTE *)val, bytes);
    g_reg_close(h);
    return rc == 0;
}

static int write_fixture(const WCHAR *path) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(f, "fixture", 7, &written, NULL);
    CloseHandle(f);
    return ok && written == 7;
}

static ULONG com_release_obj(void *obj) {
    typedef ULONG (WINAPI *pfn_rel)(void *);
    void **vt = *(void ***)obj;
    return ((pfn_rel)vt[2])(obj);
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE cb = LoadLibraryW(L"combase.dll");
    HMODULE sh = LoadLibraryW(L"shell32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ws && ole && cb && sh && adv);

    pfn_get_user_choice p_get_choice =
        (pfn_get_user_choice)(void *)GetProcAddress(ws, "GetUserChoiceForUrl");
    FARPROC p_get_choice_ord8 = GetProcAddress(ws, (LPCSTR)(ULONG_PTR)8);
    pfn_sh_cocreate_worker p_cocreate =
        (pfn_sh_cocreate_worker)(void *)GetProcAddress(ws, "SHCoCreateInstanceWorker");
    pfn_sh_create_assoc_handler p_create_handler =
        (pfn_sh_create_assoc_handler)(void *)GetProcAddress(ws, "SHCreateAssocHandler");
    CHECK(p_get_choice && (void *)p_get_choice_ord8 == (void *)p_get_choice);
    CHECK(p_cocreate && p_create_handler);

    pfn_co_init_ex p_co_init = (pfn_co_init_ex)(void *)GetProcAddress(ole, "CoInitializeEx");
    pfn_co_uninit p_co_uninit = (pfn_co_uninit)(void *)GetProcAddress(ole, "CoUninitialize");
    pfn_co_reg_class p_co_reg = (pfn_co_reg_class)(void *)GetProcAddress(ole, "CoRegisterClassObject");
    pfn_co_revoke_class p_co_rev = (pfn_co_revoke_class)(void *)GetProcAddress(ole, "CoRevokeClassObject");
    pfn_co_task_free p_co_free = (pfn_co_task_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    g_win_create_str = (pfn_win_create_str)(void *)GetProcAddress(cb, "WindowsCreateString");
    g_win_delete_str = (pfn_win_delete_str)(void *)GetProcAddress(cb, "WindowsDeleteString");
    g_win_raw_buf = (pfn_win_raw_buf)(void *)GetProcAddress(cb, "WindowsGetStringRawBuffer");
    pfn_sh_simple_pidl p_simple_pidl = (pfn_sh_simple_pidl)(void *)GetProcAddress(sh, "SHSimpleIDListFromPath");
    pfn_il_free p_il_free = (pfn_il_free)(void *)GetProcAddress(sh, "ILFree");
    pfn_sh_create_data_obj p_create_data = (pfn_sh_create_data_obj)(void *)GetProcAddress(sh, "SHCreateDataObject");
    g_reg_create_w = (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    g_reg_set_w = (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    g_reg_delete_tree_w = (pfn_reg_delete_tree_w)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    g_reg_close = (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(p_co_init && p_co_uninit && p_co_reg && p_co_rev && p_co_free);
    CHECK(g_win_create_str && g_win_delete_str && g_win_raw_buf);
    CHECK(p_simple_pidl && p_il_free && p_create_data);
    CHECK(g_reg_create_w && g_reg_set_w && g_reg_delete_tree_w && g_reg_close);

    CHECK(SUCCEEDED(p_co_init(NULL, 2 /* COINIT_APARTMENTTHREADED */)));

    // --- 1. SHCoCreateInstanceWorker ---
    void *obj = (void *)(ULONG_PTR)1;
    CHECK(p_cocreate(NULL, &k_clsid_desktop, NULL, &k_iid_ishellfolder, NULL) == E_POINTER);
    CHECK(p_cocreate(NULL, NULL, NULL, &k_iid_ishellfolder, &obj) == HR_REGDB_E_CLASSNOTREG);
    CHECK(obj == NULL);
    obj = (void *)(ULONG_PTR)1;
    CHECK(p_cocreate(L"not-a-clsid", &k_clsid_desktop, NULL, &k_iid_ishellfolder, &obj) == HR_CO_E_CLASSSTRING);
    CHECK(obj == NULL);

    // Unaligned riid + unaligned ppv for built-in Desktop via string CLSID.
    BYTE packed_iid[18];
    BYTE packed_out[10];
    memset(packed_iid, 0xA5, sizeof(packed_iid));
    memset(packed_out, 0x5A, sizeof(packed_out));
    memcpy(packed_iid + 1, &k_iid_ishellfolder, sizeof(GUID));
    CHECK(p_cocreate(
        L"{00021400-0000-0000-C000-000000000046}",
        NULL,
        NULL,
        (const GUID *)(packed_iid + 1),
        (void **)(packed_out + 1)) == S_OK);
    CHECK(packed_out[0] == 0x5A && packed_out[9] == 0x5A);
    memcpy(&obj, packed_out + 1, sizeof(obj));
    CHECK(obj != NULL);
    CHECK(com_release_obj(obj) == 1); // Shell's permanent desktop reference.

    // Reject non-executable outer IUnknown vtable.
    void *bad_vtbl[4] = {
        (void *)&g_non_exec_data, (void *)&g_non_exec_data,
        (void *)&g_non_exec_data, (void *)&g_non_exec_data,
    };
    void *bad_obj = bad_vtbl;
    CHECK(p_cocreate(NULL, &k_clsid_desktop, &bad_obj, &k_iid_iunknown, &obj) == E_POINTER);

    // Positive guest-registered in-proc COM class activation.
    guest_factory exec_factory = { g_factory_vtbl, 1, 2 };
    DWORD exec_cookie = 0;
    CHECK(p_co_reg(&k_clsid_guest_exec, &exec_factory, CLSCTX_INPROC_VAL, REGCLS_MULTI_VAL, &exec_cookie) == S_OK);
    BYTE packed_clsid[18];
    memset(packed_clsid, 0xCC, sizeof(packed_clsid));
    memcpy(packed_clsid + 1, &k_clsid_guest_exec, sizeof(GUID));
    obj = NULL;
    CHECK(p_cocreate(NULL, (const GUID *)(packed_clsid + 1), NULL, &k_iid_iexecutecommand, &obj) == S_OK);
    CHECK(obj != NULL && com_release_obj(obj) == 0);

    // --- 2. GetUserChoiceForUrl ---
    const WCHAR *test_url = L"https://example.invalid/item";
    const WCHAR *test_sid = L"S-1-5-21-9000";
    LPWSTR choice = (LPWSTR)(ULONG_PTR)1;
    CHECK(p_get_choice(test_url, NULL, NULL) == E_POINTER);
    CHECK(p_get_choice(NULL, NULL, &choice) == E_INVALIDARG && choice == NULL);
    CHECK(p_get_choice(test_url, NULL, &choice) == HR_REGDB_E_CLASSNOTREG && choice == NULL);

    guest_factory broker_factory = { g_factory_vtbl, 1, 0 };
    guest_factory defaults_factory = { g_factory_vtbl, 1, 1 };
    DWORD broker_cookie = 0, defaults_cookie = 0;
    CHECK(p_co_reg(&k_clsid_broker, &broker_factory, CLSCTX_LOCAL_VAL, REGCLS_MULTI_VAL, &broker_cookie) == S_OK);
    CHECK(p_co_reg(&k_clsid_defaults, &defaults_factory, CLSCTX_INPROC_VAL, REGCLS_MULTI_VAL, &defaults_cookie) == S_OK);

    // Single enabled candidate with user SID + unaligned output pointer.
    memset(&g_sc, 0, sizeof(g_sc));
    g_sc.expected_url = test_url;
    g_sc.expected_sid = test_sid;
    g_sc.count = 1;
    g_sc.items[0].host = L"example.invalid";
    g_sc.items[0].progid = L"Guest.Choice.Single";
    g_sc.items[0].state = 0;
    g_sc.items[0].is_default = 0;
    memset(packed_out, 0x7E, sizeof(packed_out));
    CHECK(p_get_choice(test_url, test_sid, (LPWSTR *)(packed_out + 1)) == S_OK);
    CHECK(packed_out[0] == 0x7E && packed_out[9] == 0x7E);
    memcpy(&choice, packed_out + 1, sizeof(choice));
    CHECK(choice && wcscmp(choice, L"Guest.Choice.Single") == 0);
    p_co_free(choice);

    // Undecided + single default via statics->vtable[15].
    memset(&g_sc, 0, sizeof(g_sc));
    g_sc.expected_url = test_url;
    g_sc.count = 2;
    g_sc.items[0].host = L"example.invalid";
    g_sc.items[0].progid = L"Guest.Choice.First";
    g_sc.items[0].state = 2;
    g_sc.items[0].is_default = 0;
    g_sc.items[1].host = L"example.invalid";
    g_sc.items[1].progid = L"Guest.Choice.Default";
    g_sc.items[1].state = 2;
    g_sc.items[1].is_default = 1;
    choice = NULL;
    CHECK(p_get_choice(test_url, NULL, &choice) == S_OK);
    CHECK(choice && wcscmp(choice, L"Guest.Choice.Default") == 0);
    p_co_free(choice);

    // Multiple enabled -> "Undecided".
    g_sc.items[0].state = 0;
    g_sc.items[1].state = 0;
    g_sc.items[1].is_default = 0;
    choice = NULL;
    CHECK(p_get_choice(test_url, NULL, &choice) == S_OK);
    CHECK(choice && wcscmp(choice, L"Undecided") == 0);
    p_co_free(choice);

    // Empty vector -> S_OK + NULL; NULL vector -> ERROR_NO_ASSOCIATION.
    g_sc.count = 0;
    choice = (LPWSTR)(ULONG_PTR)1;
    CHECK(p_get_choice(test_url, NULL, &choice) == S_OK && choice == NULL);
    g_sc.null_vector = 1;
    CHECK(p_get_choice(test_url, NULL, &choice) == HR_NO_ASSOCIATION && choice == NULL);

    // Non-executable slot 15 rejected with E_POINTER.
    g_sc.null_vector = 0;
    g_sc.bad_slot15 = 1;
    g_sc.count = 1;
    g_sc.items[0].state = 0;
    CHECK(p_get_choice(test_url, NULL, &choice) == E_POINTER && choice == NULL);

    CHECK(p_co_rev(defaults_cookie) == S_OK);
    CHECK(p_co_rev(broker_cookie) == S_OK);
    CHECK(g_live_objs == 0);

    // --- 3. SHCreateAssocHandler ---
    DWORD pid = GetCurrentProcessId();
    WCHAR temp_root[MAX_PATH] = {0};
    DWORD tn = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tn > 0 && tn < MAX_PATH - 64);

    WCHAR dir[MAX_PATH] = {0};
    append_w(dir, MAX_PATH, temp_root);
    if (temp_root[tn - 1] != L'\\' && temp_root[tn - 1] != L'/') {
        append_w(dir, MAX_PATH, L"\\");
    }
    append_w(dir, MAX_PATH, L"zchoice_");
    append_u32_w(dir, MAX_PATH, pid);
    CHECK(CreateDirectoryW(dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    WCHAR viewer[MAX_PATH] = {0}, tool[MAX_PATH] = {0}, picked[MAX_PATH] = {0};
    WCHAR doc1[MAX_PATH] = {0}, doc2[MAX_PATH] = {0};
    append_w(viewer, MAX_PATH, dir); append_w(viewer, MAX_PATH, L"\\viewer.exe");
    append_w(tool, MAX_PATH, dir); append_w(tool, MAX_PATH, L"\\ztool_"); append_u32_w(tool, MAX_PATH, pid); append_w(tool, MAX_PATH, L".exe");
    append_w(picked, MAX_PATH, dir); append_w(picked, MAX_PATH, L"\\zpick_"); append_u32_w(picked, MAX_PATH, pid); append_w(picked, MAX_PATH, L".exe");
    append_w(doc1, MAX_PATH, dir); append_w(doc1, MAX_PATH, L"\\a.zchoice"); append_u32_w(doc1, MAX_PATH, pid);
    append_w(doc2, MAX_PATH, dir); append_w(doc2, MAX_PATH, L"\\b.zchoice"); append_u32_w(doc2, MAX_PATH, pid);
    CHECK(write_fixture(viewer) && write_fixture(tool) && write_fixture(picked));
    CHECK(write_fixture(doc1) && write_fixture(doc2));

    WCHAR ext[64] = L".zchoice"; append_u32_w(ext, 64, pid);
    WCHAR progid[64] = L"Port.ZChoice."; append_u32_w(progid, 64, pid);
    WCHAR proto[64] = L"zchoiceproto"; append_u32_w(proto, 64, pid);
    WCHAR tool_leaf[64] = L"ztool_"; append_u32_w(tool_leaf, 64, pid); append_w(tool_leaf, 64, L".exe");
    WCHAR pick_leaf[64] = L"zpick_"; append_u32_w(pick_leaf, 64, pid); append_w(pick_leaf, 64, L".exe");

    WCHAR keybuf[256];
    WCHAR valbuf[512];
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, ext, NULL, progid));

    keybuf[0] = 0; append_w(keybuf, 256, progid); append_w(keybuf, 256, L"\\shell\\open");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, L"MultiSelectModel", L"Single"));

    keybuf[0] = 0; append_w(keybuf, 256, progid); append_w(keybuf, 256, L"\\shell\\open\\command");
    valbuf[0] = 0; append_w(valbuf, 512, L"\""); append_w(valbuf, 512, viewer); append_w(valbuf, 512, L"\" \"%1\"");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, NULL, valbuf));
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, L"DelegateExecute", k_clsid_guest_exec_str));

    keybuf[0] = 0; append_w(keybuf, 256, progid); append_w(keybuf, 256, L"\\Application");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, L"ApplicationName", L"Guest Viewer"));
    valbuf[0] = 0; append_w(valbuf, 512, viewer); append_w(valbuf, 512, L",-2");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, L"ApplicationIcon", valbuf));

    // Unaligned output for ProgID handler (0x20).
    memset(packed_out, 0x33, sizeof(packed_out));
    CHECK(p_create_handler(0x20u, ext, progid, (void **)(packed_out + 1)) == S_OK);
    CHECK(packed_out[0] == 0x33 && packed_out[9] == 0x33);
    void *handler = NULL;
    memcpy(&handler, packed_out + 1, sizeof(handler));
    CHECK(handler != NULL);

    void **hvt = *(void ***)handler;
    typedef HRESULT (WINAPI *pfn_qi)(void *, const GUID *, void **);
    typedef HRESULT (WINAPI *pfn_get_str)(void *, LPWSTR *);
    typedef HRESULT (WINAPI *pfn_get_icon)(void *, LPWSTR *, int *);
    typedef HRESULT (WINAPI *pfn_noarg)(void *);
    typedef HRESULT (WINAPI *pfn_make_def)(void *, LPCWSTR);
    typedef HRESULT (WINAPI *pfn_invoke)(void *, void *);
    typedef HRESULT (WINAPI *pfn_create_inv)(void *, void *, void **);

    void *qi_out = NULL;
    CHECK(((pfn_qi)hvt[0])(handler, &k_iid_iassochandler, &qi_out) == S_OK && qi_out == handler);
    com_release_obj(qi_out);

    LPWSTR out_s = NULL;
    CHECK(((pfn_get_str)hvt[3])(handler, &out_s) == S_OK && out_s && _wcsicmp(out_s, viewer) == 0);
    p_co_free(out_s);
    out_s = NULL;
    CHECK(((pfn_get_str)hvt[4])(handler, &out_s) == S_OK && out_s && wcscmp(out_s, L"Guest Viewer") == 0);
    p_co_free(out_s);

    BYTE packed_idx[6];
    memset(packed_idx, 0x99, sizeof(packed_idx));
    out_s = NULL;
    CHECK(((pfn_get_icon)hvt[5])(handler, &out_s, (int *)(packed_idx + 1)) == S_OK);
    CHECK(packed_idx[0] == 0x99 && packed_idx[5] == 0x99);
    int icon_idx = 0;
    memcpy(&icon_idx, packed_idx + 1, sizeof(icon_idx));
    CHECK(out_s && _wcsicmp(out_s, viewer) == 0 && icon_idx == -2);
    p_co_free(out_s);

    CHECK(((pfn_noarg)hvt[6])(handler) == S_OK);
    CHECK(((pfn_make_def)hvt[7])(handler, NULL) == E_INVALIDARG);
    CHECK(((pfn_make_def)hvt[7])(handler, L"Default") == HR_ACCESS_DENIED);
    CHECK(((pfn_invoke)hvt[8])(handler, &bad_obj) == E_POINTER);

    // Positive CreateInvoker + DelegateExecute Invoke via SHCoCreateInstanceWorker.
    void *pidl1 = p_simple_pidl(doc1);
    void *pidl2 = p_simple_pidl(doc2);
    CHECK(pidl1 && pidl2);
    const void *one[1] = { pidl1 };
    const void *two[2] = { pidl1, pidl2 };
    void *dobj1 = NULL, *dobj2 = NULL;
    CHECK(p_create_data(NULL, 1, one, NULL, &k_iid_idataobject, &dobj1) == S_OK && dobj1);
    CHECK(p_create_data(NULL, 2, two, NULL, &k_iid_idataobject, &dobj2) == S_OK && dobj2);
    p_il_free(pidl1);
    p_il_free(pidl2);

    void *inv1 = NULL, *inv2 = NULL;
    CHECK(((pfn_create_inv)hvt[9])(handler, dobj1, &inv1) == S_OK && inv1);
    CHECK(com_release_obj(dobj1) == 0);
    void **ivt1 = *(void ***)inv1;
    CHECK(((pfn_noarg)ivt1[3])(inv1) == S_OK);
    CHECK(((pfn_noarg)ivt1[4])(inv1) == S_OK && g_exec_hits == 1);
    CHECK(com_release_obj(inv1) == 0);

    CHECK(((pfn_create_inv)hvt[9])(handler, dobj2, &inv2) == S_OK && inv2);
    CHECK(com_release_obj(dobj2) == 0);
    void **ivt2 = *(void ***)inv2;
    CHECK(((pfn_noarg)ivt2[3])(inv2) == S_FALSE);
    CHECK(((pfn_noarg)ivt2[4])(inv2) == HR_NO_ASSOCIATION);
    CHECK(com_release_obj(inv2) == 0);
    CHECK(com_release_obj(handler) == 0);

    // SupportedTypes (0x80) and NoOpenWith (0x10).
    WCHAR app_sub[128] = L"Applications\\"; append_w(app_sub, 128, tool_leaf);
    keybuf[0] = 0; append_w(keybuf, 256, app_sub); append_w(keybuf, 256, L"\\shell\\open\\command");
    valbuf[0] = 0; append_w(valbuf, 512, L"\""); append_w(valbuf, 512, tool); append_w(valbuf, 512, L"\" \"%1\"");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, NULL, valbuf));
    keybuf[0] = 0; append_w(keybuf, 256, app_sub); append_w(keybuf, 256, L"\\SupportedTypes");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, L".other", L""));

    void *h_app = (void *)(ULONG_PTR)1;
    CHECK(p_create_handler(0x80u, ext, tool_leaf, &h_app) == E_FAIL && h_app == NULL);
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, ext, L""));
    CHECK(p_create_handler(0x80u, ext, tool_leaf, &h_app) == S_OK && h_app);
    CHECK(com_release_obj(h_app) == 0);
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, app_sub, L"NoOpenWith", L""));
    CHECK(p_create_handler(0x10u, ext, tool_leaf, &h_app) == E_FAIL && h_app == NULL);

    // User-selected application (0x08) + UNC rejection.
    CHECK(p_create_handler(0x08u, ext, picked, &h_app) == S_OK && h_app);
    CHECK(com_release_obj(h_app) == 0);
    CHECK(p_create_handler(0x08u, ext, L"\\\\server\\share\\picked.exe", &h_app) == E_FAIL && h_app == NULL);

    // Protocol handler (no leading dot).
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, proto, L"URL Protocol", L""));
    keybuf[0] = 0; append_w(keybuf, 256, proto); append_w(keybuf, 256, L"\\shell\\open\\command");
    valbuf[0] = 0; append_w(valbuf, 512, L"\""); append_w(valbuf, 512, viewer); append_w(valbuf, 512, L"\" \"%1\"");
    CHECK(reg_set_sz(HKEY_CLASSES_ROOT, keybuf, NULL, valbuf));
    void *h_proto = NULL;
    CHECK(p_create_handler(0x20u, proto, proto, &h_proto) == S_OK && h_proto);
    void **pvt = *(void ***)h_proto;
    CHECK(((pfn_noarg)pvt[6])(h_proto) == S_OK);
    CHECK(com_release_obj(h_proto) == 0);

    CHECK(p_co_rev(exec_cookie) == S_OK);
    CHECK(g_live_objs == 0);

    // Cleanup only PID-scoped test registry keys and files.
    g_reg_delete_tree_w(HKEY_CLASSES_ROOT, ext);
    g_reg_delete_tree_w(HKEY_CLASSES_ROOT, progid);
    g_reg_delete_tree_w(HKEY_CLASSES_ROOT, proto);
    g_reg_delete_tree_w(HKEY_CLASSES_ROOT, app_sub);
    keybuf[0] = 0; append_w(keybuf, 256, L"Software\\Classes\\Applications\\"); append_w(keybuf, 256, pick_leaf);
    g_reg_delete_tree_w(HKEY_CURRENT_USER, keybuf);
    DeleteFileW(viewer);
    DeleteFileW(tool);
    DeleteFileW(picked);
    DeleteFileW(doc1);
    DeleteFileW(doc2);
    RemoveDirectoryW(dir);

    p_co_uninit();
    puts("PASS zero_storage_choice");
    return 0;
}
