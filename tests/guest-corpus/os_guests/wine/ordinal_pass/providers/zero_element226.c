// Dynamic Win64 guest test for windows.storage.dll Wine 12 ordinal-only exports:
//   - #764 AssocCreateElement (3-arg Win64 ABI)
//   - #765 AssocElemCreateForKey (4-arg Win64 ABI)
//
// Exercises:
//   - Ordinal-only lookup on windows.storage.dll (and negative named-lookup checks)
//   - Retail CLSID dispatch, unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE, unsupported IID -> E_NOINTERFACE
//   - Multi-interface COM IUnknown identity across IObjectWithQuerySource, IAssociationElement,
//     IPersistString2/IPersist, IInitializeAssociations, and SyncRoot-only ISyncRootStorageProviderData
//   - Exact retail IPersist::GetClassID, SetFlags/GetFlags, SetString/GetString, and SetSource/GetSource
//   - Real guest registry backing for #765 AssocElemCreateForKey: QueryString, QueryDword,
//     QueryGuid (Clsid & ShellEx\%s), QueryExists, QueryDirect (FLAGGED_BYTE_BLOB),
//     default/explicit verb queries, runas Elevate/IsolatedCommand, and QueryObject verb/parent delegates
//   - Key-based registry resolution for Progid (CurVer), ProgidIgnoreUnknown, Application,
//     Clsid, System, Client, Kind, Location, Protocol, and FixedProgIdForFile elements
//   - Unaligned buffers + 0x4000 PAGE_NOACCESS guard-page checks on inputs and outputs
//   - Guest-implemented custom IQuerySource passed to SetSource + mid-session vtable tampering revalidation
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE              0x4000u
#define HR_NO_ASSOCIATION        ((HRESULT)0x80070483L)
#define HR_NOT_FOUND             ((HRESULT)0x80070490L)
#define HR_CLASSNOTAVAILABLE     ((HRESULT)0x80040111L)
#define HR_E_UNEXPECTED          ((HRESULT)0x8000FFFFL)

#define AQ_DIRECT                0x010F0000u
#define AQNS_FRIENDLYTYPENAME    0x00170000u
#define AQNS_DEFAULTICON         0x00070001u
#define AQNS_CLSID               0x00470003u
#define AQNS_SHELLEX             0x81470002u
#define AQE_ISUSERDEFAULT        0x00020006u
#define AQE_ISDEFAULT            0x00020007u

#define AQVS_COMMAND             0x02070000u
#define AQVS_DDEAPPLICATION      0x02070003u
#define AQVS_DDETOPIC            0x02070004u
#define AQVS_APPLICATION_PATH    0x02010007u
#define AQVS_APP_FRIENDLYNAME    0x02170008u
#define AQVS_VERB                0x0207000Bu
#define AQVS_ISOLATED_COMMAND    0x02070012u
#define AQVS_APPLICATION_ICON    0x0207001Bu
#define AQVS_PROTOCOL            0x0201001Cu
#define AQVS_ELEVATE             0x02020011u
#define AQVO_SHELLVERB_DELEGATE  0x0220000Eu
#define AQVO_PARENT              0x0220001Du

typedef HRESULT (WINAPI *pfn_assoc_create_element)(const GUID *clsid, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *pfn_assoc_elem_create_for_key)(
    const GUID *clsid, HKEY hkey, const GUID *riid, void **ppv);

typedef void *  (WINAPI *pfn_co_task_alloc)(size_t);
typedef void    (WINAPI *pfn_co_task_free)(void *);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

typedef HRESULT (WINAPI *pfn_com_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_com_addref)(void *);
typedef ULONG   (WINAPI *pfn_com_release)(void *);

typedef HRESULT (WINAPI *pfn_owqs_set_source)(void *, void *);
typedef HRESULT (WINAPI *pfn_owqs_get_source)(void *, const GUID *, void **);

typedef HRESULT (WINAPI *pfn_ae_qstr)(void *, UINT, LPCWSTR, LPWSTR *);
typedef HRESULT (WINAPI *pfn_ae_qdw)(void *, UINT, LPCWSTR, DWORD *);
typedef HRESULT (WINAPI *pfn_ae_qguid)(void *, UINT, LPCWSTR, GUID *);
typedef HRESULT (WINAPI *pfn_ae_qexists)(void *, UINT, LPCWSTR);
typedef HRESULT (WINAPI *pfn_ae_qdirect)(void *, UINT, LPCWSTR, void **);
typedef HRESULT (WINAPI *pfn_ae_qobj)(void *, UINT, LPCWSTR, const GUID *, void **);

typedef HRESULT (WINAPI *pfn_ps2_get_clsid)(void *, GUID *);
typedef HRESULT (WINAPI *pfn_ps2_set_str)(void *, LPCWSTR);
typedef HRESULT (WINAPI *pfn_ps2_get_str)(void *, LPWSTR *);

typedef HRESULT (WINAPI *pfn_init_set_flags)(void *, DWORD);
typedef HRESULT (WINAPI *pfn_init_get_flags)(void *, DWORD *);
typedef HRESULT (WINAPI *pfn_init_set_key)(void *, LPCWSTR);

typedef HRESULT (WINAPI *pfn_sr_set_data)(void *, const uint64_t *);
typedef HRESULT (WINAPI *pfn_sr_get_data)(void *, uint64_t *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iassoc_elem = {
    0xD8F6AD5Bu, 0xB44Fu, 0x4BCCu, {0x88, 0xFD, 0xEB, 0x34, 0x73, 0xDB, 0x75, 0x02}};
static const GUID k_iid_iobj_with_qs = {
    0xB3DCB623u, 0x4280u, 0x4EB1u, {0x84, 0xB3, 0x8D, 0x07, 0xE8, 0x4F, 0x29, 0x9A}};
static const GUID k_iid_ipersist_str2 = {
    0x3C44BA76u, 0xDE0Eu, 0x4049u, {0xB6, 0xE4, 0x6B, 0x31, 0xA5, 0x26, 0x27, 0x07}};
static const GUID k_iid_ipersist = {
    0x0000010Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iinit_assoc = {
    0x1BEE549Bu, 0x0BF4u, 0x4C81u, {0x88, 0xB3, 0xAD, 0x5B, 0xF3, 0xAB, 0x0A, 0xC4}};
static const GUID k_iid_isync_root_data = {
    0xF2DE7931u, 0x44DDu, 0x46D7u, {0x82, 0x45, 0x0C, 0xB9, 0xDE, 0x20, 0x00, 0x34}};
static const GUID k_iid_iquery_source = {
    0x7BC28AC2u, 0x0D9Cu, 0x4941u, {0xBB, 0x9A, 0x72, 0xBE, 0xCB, 0x18, 0x4F, 0xAC}};

static const GUID k_clsid_shell = {
    0xC461837Fu, 0xEA59u, 0x494Au, {0xB7, 0xC6, 0xCD, 0x04, 0x0E, 0x37, 0x18, 0x5E}};
static const GUID k_clsid_progid = {
    0x9016D0DDu, 0x7C41u, 0x46CCu, {0xA6, 0x64, 0xBF, 0x22, 0xF7, 0xCB, 0x18, 0x6A}};
static const GUID k_clsid_progid_ignore = {
    0x503167C9u, 0x0060u, 0x471Du, {0x9D, 0xEA, 0xC1, 0xE3, 0x30, 0x6E, 0xC3, 0x47}};
static const GUID k_clsid_fixed_progid = {
    0xE88C538Au, 0xC610u, 0x46D5u, {0xAA, 0x52, 0xD7, 0x6B, 0xF6, 0xAD, 0xB1, 0xFC}};
static const GUID k_clsid_protocol = {
    0x5E9B1783u, 0x9D2Du, 0x449Cu, {0xA5, 0xB2, 0x12, 0x3D, 0x05, 0x22, 0x8C, 0x46}};
static const GUID k_clsid_clsid = {
    0x57AEA081u, 0x5EE9u, 0x4C27u, {0xB2, 0x18, 0xC4, 0xB7, 0x02, 0x96, 0x4C, 0x54}};
static const GUID k_clsid_system = {
    0xA6C4BAADu, 0x4AF5u, 0x4191u, {0x86, 0x85, 0xC2, 0xC8, 0x95, 0x3A, 0x14, 0x8C}};
static const GUID k_clsid_application = {
    0x0C2BF91Bu, 0x8746u, 0x4FB1u, {0xB4, 0xD7, 0x7C, 0x03, 0xF8, 0x90, 0xB1, 0x68}};
static const GUID k_clsid_client = {
    0x3C81E7FAu, 0x1F3Bu, 0x464Au, {0xA3, 0x50, 0x11, 0x4A, 0x25, 0xBE, 0xB2, 0xA2}};
static const GUID k_clsid_kind = {
    0xCDB9B0ECu, 0xFE14u, 0x4303u, {0x84, 0xA4, 0xDE, 0xFD, 0xC0, 0x4A, 0x0D, 0x6F}};
static const GUID k_clsid_location = {
    0xF7DCD9CFu, 0xDD0Bu, 0x4691u, {0xA7, 0xB3, 0x67, 0xF0, 0x17, 0xA4, 0x76, 0x1E}};
static const GUID k_clsid_fixed_file = {
    0xA4917C8Eu, 0x34DEu, 0x4728u, {0xA6, 0xE5, 0xC2, 0xEB, 0x34, 0xEF, 0x20, 0x25}};
static const GUID k_clsid_sync_root = {
    0x62896085u, 0x4E56u, 0x4EDAu, {0x81, 0x27, 0xE4, 0xA2, 0x45, 0xAF, 0xF6, 0xF7}};

static const GUID k_unknown_guid = {
    0x11111111u, 0x2222u, 0x3333u, {0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55}};
static const GUID k_handler_guid = {
    0xA1B2C3D4u, 0x1122u, 0x3344u, {0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC}};
static const GUID k_shellex_guid = {
    0xDEADBEEFu, 0x1234u, 0x5678u, {0x9A, 0xBC, 0xDE, 0xF0, 0x12, 0x34, 0x56, 0x78}};

static pfn_co_task_alloc   g_co_task_alloc = NULL;
static pfn_co_task_free    g_co_task_free = NULL;
static pfn_reg_create_w    g_reg_create_w = NULL;
static pfn_reg_open_w      g_reg_open_w = NULL;
static pfn_reg_set_w       g_reg_set_w = NULL;
static pfn_reg_del_tree_w  g_reg_del_tree_w = NULL;
static pfn_reg_close       g_reg_close = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static int wcs_ieq(LPCWSTR a, LPCWSTR b) {
    if (!a || !b) return 0;
    while (*a || *b) {
        WCHAR ca = *a++, cb = *b++;
        if (ca >= L'A' && ca <= L'Z') ca = (WCHAR)(ca + (L'a' - L'A'));
        if (cb >= L'A' && cb <= L'Z') cb = (WCHAR)(cb + (L'a' - L'A'));
        if (ca != cb) return 0;
    }
    return 1;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    void **vt = *(void ***)obj;
    return ((pfn_com_qi)vt[0])(obj, iid, out);
}

static ULONG com_addref(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_addref)vt[1])(obj);
}

static ULONG com_release(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_release)vt[2])(obj);
}

// --- Guest-implemented custom IQuerySource with mid-session vtable tampering ---

static LONG g_live_mock_qs = 0;
static DWORD g_non_exec_sentinel = 0xDEADBEEFu;

typedef struct {
    void **vtbl;
    LONG   refs;
    int    tampered;
} guest_mock_qs;

static void *g_mock_qs_vtbl_good[11];
static void *g_mock_qs_vtbl_bad[11];

static HRESULT WINAPI gqs_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iquery_source)) {
        InterlockedIncrement(&((guest_mock_qs *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gqs_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_mock_qs *)self)->refs);
}

static ULONG WINAPI gqs_release(void *self) {
    guest_mock_qs *m = (guest_mock_qs *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        InterlockedDecrement(&g_live_mock_qs);
        HeapFree(GetProcessHeap(), 0, m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI gqs_query_str(void *self, LPCWSTR sub, LPCWSTR val, LPWSTR *out) {
    (void)sub;
    (void)val;
    guest_mock_qs *m = (guest_mock_qs *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (m->tampered) return E_FAIL;
    static const WCHAR k_val[] = L"GuestMockSourceString";
    size_t bytes = sizeof(k_val);
    LPWSTR copy = (LPWSTR)g_co_task_alloc(bytes);
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, k_val, bytes);
    *out = copy;
    // Tamper slot 4 to non-executable data so the next QueryString must be rejected.
    m->tampered = 1;
    m->vtbl = g_mock_qs_vtbl_bad;
    return S_OK;
}

// --- Guest-implemented reentrant IQuerySource for safety/reentry/recursion tests ---

static LONG g_live_re_qs = 0;

typedef struct {
    void **vtbl;
    LONG   refs;
    int    mode;
    void  *target_ae;
    void  *target_init;
    void  *target_owqs;
    void  *alt_source;
    BYTE  *protect_page;
    DWORD  observed_flags;
    int    depth_hits;
    int    addref_inner_ok;
} guest_reentrant_qs;

static void *g_re_qs_vtbl[11];

static HRESULT alloc_guest_wstr(LPCWSTR text, LPWSTR *out) {
    size_t bytes = (wcslen(text) + 1u) * sizeof(WCHAR);
    LPWSTR copy = (LPWSTR)g_co_task_alloc(bytes);
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, text, bytes);
    *out = copy;
    return S_OK;
}

static HRESULT WINAPI greqs_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iquery_source)) {
        InterlockedIncrement(&((guest_reentrant_qs *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI greqs_addref(void *self) {
    guest_reentrant_qs *m = (guest_reentrant_qs *)self;
    LONG r = InterlockedIncrement(&m->refs);
    if (m->mode == 5) {
        m->mode = 0;
        HRESULT hr = ((pfn_owqs_set_source)(*(void ***)m->target_owqs)[3])(
            m->target_owqs, m->alt_source);
        m->addref_inner_ok = (hr == S_OK);
    }
    return (ULONG)r;
}

static ULONG WINAPI greqs_release(void *self) {
    guest_reentrant_qs *m = (guest_reentrant_qs *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        InterlockedDecrement(&g_live_re_qs);
        HeapFree(GetProcessHeap(), 0, m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI greqs_query_str(void *self, LPCWSTR sub, LPCWSTR val, LPWSTR *out) {
    (void)sub;
    (void)val;
    guest_reentrant_qs *m = (guest_reentrant_qs *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (m->mode == 1) {
        // Reentrant SetFlags/GetFlags + single nested QueryString without deadlock.
        m->mode = 0;
        void **ivt = *(void ***)m->target_init;
        if (((pfn_init_set_flags)ivt[3])(m->target_init, 0x2468ACE0u) != S_OK) return E_FAIL;
        if (((pfn_init_get_flags)ivt[4])(m->target_init, &m->observed_flags) != S_OK) return E_FAIL;
        LPWSTR nested = NULL;
        HRESULT nhr = ((pfn_ae_qstr)(*(void ***)m->target_ae)[3])(
            m->target_ae, AQ_DIRECT, L"N", &nested);
        if (nhr != S_OK || !nested || wcscmp(nested, L"GuestReNormal") != 0) {
            if (nested) g_co_task_free(nested);
            return E_FAIL;
        }
        g_co_task_free(nested);
        return alloc_guest_wstr(L"GuestReOuter", out);
    }
    if (m->mode == 2) {
        // Drop caller's last external ref during callback; pinned Arc must keep call safe.
        m->mode = 0;
        if (com_release(m->target_ae) != 0) return E_FAIL;
        return alloc_guest_wstr(L"GuestReSurvived", out);
    }
    if (m->mode == 3) {
        // Revoke output page writeability during callback; post-reentry revalidation must reject.
        m->mode = 0;
        DWORD old_p = 0;
        if (!VirtualProtect(m->protect_page, PAGE_STRIDE, PAGE_NOACCESS, &old_p)) return E_FAIL;
        return alloc_guest_wstr(L"GuestReProtected", out);
    }
    if (m->mode == 4) {
        // Unbounded recursive QueryString: host must bound recursion cleanly with E_FAIL.
        m->depth_hits++;
        LPWSTR nested = NULL;
        HRESULT nhr = ((pfn_ae_qstr)(*(void ***)m->target_ae)[3])(
            m->target_ae, AQ_DIRECT, L"L", &nested);
        if (nested) g_co_task_free(nested);
        return nhr;
    }
    return alloc_guest_wstr(L"GuestReNormal", out);
}

static HRESULT WINAPI greqs_open_source(void *self, LPCWSTR sub, void **out) {
    (void)sub;
    if (!out) return E_POINTER;
    InterlockedIncrement(&((guest_reentrant_qs *)self)->refs);
    *out = self;
    return S_OK;
}

static int reg_set_sz(HKEY root, LPCWSTR subkey, LPCWSTR name, LPCWSTR value) {
    HKEY key = NULL;
    if (g_reg_create_w(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, NULL) != 0)
        return 0;
    LONG rc = g_reg_set_w(key, name, 0, REG_SZ, (const BYTE *)value, (DWORD)(wcslen(value) + 1) * 2u);
    g_reg_close(key);
    return rc == 0;
}

static int reg_set_dword(HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD value) {
    HKEY key = NULL;
    if (g_reg_create_w(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, NULL) != 0)
        return 0;
    LONG rc = g_reg_set_w(key, name, 0, REG_DWORD, (const BYTE *)&value, sizeof(value));
    g_reg_close(key);
    return rc == 0;
}

static int reg_set_binary(HKEY root, LPCWSTR subkey, LPCWSTR name, const BYTE *data, DWORD len) {
    HKEY key = NULL;
    if (g_reg_create_w(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, NULL) != 0)
        return 0;
    LONG rc = g_reg_set_w(key, name, 0, REG_BINARY, data, len);
    g_reg_close(key);
    return rc == 0;
}

static int reg_subkey_exists(HKEY root, LPCWSTR subkey) {
    HKEY key = NULL;
    if (g_reg_open_w(root, subkey, 0, KEY_READ, &key) == 0 && key) {
        g_reg_close(key);
        return 1;
    }
    return 0;
}

static int check_elem_key_string(
    pfn_assoc_create_element p764,
    const GUID *clsid,
    LPCWSTR key,
    UINT aq,
    LPCWSTR expected) {
    void *init = NULL;
    if (p764(clsid, &k_iid_iinit_assoc, &init) != S_OK || !init) return 0;
    void **ivt = *(void ***)init;
    if (((pfn_init_set_key)ivt[5])(init, key) != S_OK) {
        com_release(init);
        return 0;
    }
    void *ae = NULL;
    if (com_qi(init, &k_iid_iassoc_elem, &ae) != S_OK || !ae) {
        com_release(init);
        return 0;
    }
    void **avt = *(void ***)ae;
    LPWSTR s = NULL;
    HRESULT hr = ((pfn_ae_qstr)avt[3])(ae, aq, NULL, &s);
    int ok = (hr == S_OK && s && wcscmp(s, expected) == 0);
    if (s) g_co_task_free(s);
    com_release(ae);
    if (com_release(init) != 0) ok = 0;
    return ok;
}

int main(void) {
    HMODULE ws  = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ws && ole && adv);

    pfn_assoc_create_element p764 =
        (pfn_assoc_create_element)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(764));
    pfn_assoc_elem_create_for_key p765 =
        (pfn_assoc_elem_create_for_key)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(765));
    CHECK(p764 != NULL);
    CHECK(p765 != NULL);
    CHECK((void *)p764 != (void *)p765);
    HMODULE shell32 = LoadLibraryA("shell32.dll");
    CHECK(shell32 != NULL);
    CHECK((void *)p765 != (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(765)));
    FreeLibrary(shell32);
    // Ordinal-only in Wine 12 / retail windows.storage.dll: must not resolve by name.
    CHECK(GetProcAddress(ws, "AssocCreateElement") == NULL);
    CHECK(GetProcAddress(ws, "AssocElemCreateForKey") == NULL);

    g_co_task_alloc  = (pfn_co_task_alloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    g_co_task_free   = (pfn_co_task_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    g_reg_create_w   = (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    g_reg_open_w     = (pfn_reg_open_w)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    g_reg_set_w      = (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    g_reg_del_tree_w = (pfn_reg_del_tree_w)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    g_reg_close      = (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(g_co_task_alloc && g_co_task_free);
    CHECK(g_reg_create_w && g_reg_open_w && g_reg_set_w && g_reg_del_tree_w && g_reg_close);

    // Guard-page buffer (0x4000 RW followed by 0x4000 PAGE_NOACCESS).
    BYTE *guard_buf = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_buf != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_buf + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *noaccess = guard_buf + PAGE_STRIDE;

    static const WCHAR k_reg_key[]      = L"PortElem226GuestKey";
    static const WCHAR k_ext[]          = L".portelem226g";
    static const WCHAR k_prog_old[]     = L"PortElem226Guest.Old";
    static const WCHAR k_prog_new[]     = L"PortElem226Guest.New";
    static const WCHAR k_app_sub[]      = L"Applications\\elem226guest.exe";
    static const WCHAR k_clsid_id[]     = L"{22600001-1111-2222-3333-444444444444}";
    static const WCHAR k_clsid_sub[]    = L"CLSID\\{22600001-1111-2222-3333-444444444444}";
    static const WCHAR k_sys_sub[]      = L"SystemFileAssociations\\.elem226gsys";
    static const WCHAR k_kind_sub[]     = L"Kind.elem226gkind";
    static const WCHAR k_loc_sub[]      = L"Software\\PortElem226GuestLoc";
    static const WCHAR k_client_base[]  = L"SOFTWARE\\Clients\\Elem226GuestMail";
    static const WCHAR k_client_sub[]   = L"SOFTWARE\\Clients\\Elem226GuestMail\\GuestMailer";
    static const WCHAR k_proto[]        = L"elem226gproto";
    static const WCHAR k_fixed_file[]   = L"PortElem226Guest.FixedFile";

    int rc = 1;
    HKEY opened_key = NULL;
    BYTE *re_out_page = NULL;
    WCHAR temp_exe[MAX_PATH];
    WCHAR open_cmd[MAX_PATH + 32];
    temp_exe[0] = 0;
    open_cmd[0] = 0;

    // -----------------------------------------------------------------------
    // 1. Negative & guard-page checks on #764 and #765
    // -----------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0x1234;
        if (p764(&k_clsid_shell, &k_iid_iassoc_elem, NULL) != E_POINTER) goto cleanup;
        if (p764(&k_clsid_shell, &k_iid_iassoc_elem, (void **)noaccess) != E_POINTER) goto cleanup;
        if (p764(NULL, &k_iid_iassoc_elem, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p764((const GUID *)noaccess, &k_iid_iassoc_elem, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p764(&k_clsid_shell, NULL, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p764(&k_clsid_shell, (const GUID *)noaccess, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p764(&k_unknown_guid, &k_iid_iassoc_elem, &out) != HR_CLASSNOTAVAILABLE || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p764(&k_clsid_shell, &k_unknown_guid, &out) != E_NOINTERFACE || out != NULL) goto cleanup;

        if (p765(&k_clsid_shell, HKEY_CURRENT_USER, &k_iid_iassoc_elem, NULL) != E_POINTER) goto cleanup;
        if (p765(&k_clsid_shell, HKEY_CURRENT_USER, &k_iid_iassoc_elem, (void **)noaccess) != E_POINTER) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p765(&k_unknown_guid, HKEY_CURRENT_USER, &k_iid_iassoc_elem, &out) != HR_CLASSNOTAVAILABLE || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p765(&k_clsid_shell, NULL, &k_iid_iassoc_elem, &out) >= 0 || out != NULL) goto cleanup;
    }

    // -----------------------------------------------------------------------
    // 2. #764 COM identity, unaligned buffers, GetClassID, SyncRoot interface
    // -----------------------------------------------------------------------
    {
        BYTE packed_clsid[18], packed_iid[18], packed_out[10];
        memset(packed_clsid, 0x33, sizeof(packed_clsid));
        memset(packed_iid, 0x44, sizeof(packed_iid));
        memset(packed_out, 0x55, sizeof(packed_out));
        memcpy(packed_clsid + 1, &k_clsid_sync_root, sizeof(GUID));
        memcpy(packed_iid + 1, &k_iid_iassoc_elem, sizeof(GUID));

        if (p764((const GUID *)(packed_clsid + 1), (const GUID *)(packed_iid + 1), (void **)(packed_out + 1)) != S_OK)
            goto cleanup;
        if (packed_out[0] != 0x55 || packed_out[9] != 0x55) goto cleanup;
        void *ae = NULL;
        memcpy(&ae, packed_out + 1, sizeof(ae));
        if (!ae) goto cleanup;

        void *unk1 = NULL, *unk2 = NULL, *ps2 = NULL, *ps1 = NULL, *init = NULL, *sr = NULL;
        if (com_qi(ae, &k_iid_iunknown, &unk1) != S_OK || !unk1) goto cleanup;
        if (com_qi(ae, &k_iid_ipersist_str2, &ps2) != S_OK || !ps2) goto cleanup;
        if (com_qi(ae, &k_iid_ipersist, &ps1) != S_OK || ps1 != ps2) goto cleanup;
        if (com_qi(ps2, &k_iid_iunknown, &unk2) != S_OK || unk2 != unk1) goto cleanup;
        if (com_qi(ae, &k_iid_iinit_assoc, &init) != S_OK || !init) goto cleanup;
        if (com_qi(ae, &k_iid_isync_root_data, &sr) != S_OK || !sr) goto cleanup;

        // Unaligned GetClassID.
        BYTE packed_cid[18];
        memset(packed_cid, 0xAA, sizeof(packed_cid));
        void **pvt = *(void ***)ps2;
        if (((pfn_ps2_get_clsid)pvt[3])(ps2, (GUID *)(packed_cid + 1)) != S_OK) goto cleanup;
        if (packed_cid[0] != 0xAA || packed_cid[17] != 0xAA) goto cleanup;
        if (!guid_eq((const GUID *)(packed_cid + 1), &k_clsid_sync_root)) goto cleanup;

        // GetString before SetString -> ERROR_NOT_FOUND (0x80070490); empty SetString -> E_INVALIDARG.
        LPWSTR s = (LPWSTR)(uintptr_t)0x9999;
        if (((pfn_ps2_get_str)pvt[5])(ps2, &s) != HR_NOT_FOUND || s != NULL) goto cleanup;
        if (((pfn_ps2_set_str)pvt[4])(ps2, L"") != E_INVALIDARG) goto cleanup;
        if (((pfn_ps2_set_str)pvt[4])(ps2, (LPCWSTR)noaccess) != E_POINTER) goto cleanup;

        // SetFlags / GetFlags unaligned roundtrip.
        void **ivt = *(void ***)init;
        if (((pfn_init_set_flags)ivt[3])(init, 0xCAFEBABEu) != S_OK) goto cleanup;
        BYTE packed_flags[6];
        memset(packed_flags, 0x77, sizeof(packed_flags));
        if (((pfn_init_get_flags)ivt[4])(init, (DWORD *)(packed_flags + 1)) != S_OK) goto cleanup;
        DWORD got_flags = 0;
        memcpy(&got_flags, packed_flags + 1, sizeof(got_flags));
        if (packed_flags[0] != 0x77 || packed_flags[5] != 0x77 || got_flags != 0xCAFEBABEu) goto cleanup;

        // ISyncRootStorageProviderData Set/Get roundtrip.
        void **svt = *(void ***)sr;
        uint64_t sr_in = 0x0123456789ABCDEFull, sr_out = 0;
        if (((pfn_sr_set_data)svt[3])(sr, &sr_in) != S_OK) goto cleanup;
        if (((pfn_sr_get_data)svt[4])(sr, &sr_out) != S_OK || sr_out != sr_in) goto cleanup;
        if (((pfn_sr_set_data)svt[3])(sr, (const uint64_t *)noaccess) != E_POINTER) goto cleanup;
        if (((pfn_sr_get_data)svt[4])(sr, (uint64_t *)noaccess) != E_POINTER) goto cleanup;

        com_release(sr);
        com_release(init);
        com_release(ps1);
        com_release(ps2);
        com_release(unk2);
        com_release(unk1);
        if (com_release(ae) != 0) goto cleanup;

        // Regular Shell element must NOT expose ISyncRootStorageProviderData.
        void *sh_ae = NULL;
        if (p764(&k_clsid_shell, &k_iid_iassoc_elem, &sh_ae) != S_OK || !sh_ae) goto cleanup;
        void *sh_sr = (void *)(uintptr_t)0x1234;
        if (com_qi(sh_ae, &k_iid_isync_root_data, &sh_sr) != E_NOINTERFACE || sh_sr != NULL) {
            com_release(sh_ae);
            goto cleanup;
        }
        if (com_release(sh_ae) != 0) goto cleanup;

        // FixedProgId element must report CLSID_AssocProgidElement from GetClassID.
        void *fp_ps2 = NULL;
        if (p764(&k_clsid_fixed_progid, &k_iid_ipersist_str2, &fp_ps2) != S_OK || !fp_ps2) goto cleanup;
        GUID fp_cid;
        memset(&fp_cid, 0, sizeof(fp_cid));
        if (((pfn_ps2_get_clsid)(*(void ***)fp_ps2)[3])(fp_ps2, &fp_cid) != S_OK ||
            !guid_eq(&fp_cid, &k_clsid_progid)) {
            com_release(fp_ps2);
            goto cleanup;
        }
        if (com_release(fp_ps2) != 0) goto cleanup;
    }

    // -----------------------------------------------------------------------
    // 3. #765 AssocElemCreateForKey with real guest registry + verb delegates
    // -----------------------------------------------------------------------
    {
        WCHAR temp_dir[MAX_PATH];
        DWORD td_len = GetTempPathW(MAX_PATH, temp_dir);
        if (td_len == 0 || td_len + 16u >= MAX_PATH) goto cleanup;
        if (temp_dir[td_len - 1] != L'\\') {
            temp_dir[td_len++] = L'\\';
            temp_dir[td_len] = 0;
        }
        wcscpy(temp_exe, temp_dir);
        wcscat(temp_exe, L"guest226.exe");
        HANDLE htmp = CreateFileW(
            temp_exe, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        if (htmp == INVALID_HANDLE_VALUE) {
            temp_exe[0] = 0;
            goto cleanup;
        }
        CloseHandle(htmp);
        open_cmd[0] = L'"';
        open_cmd[1] = 0;
        wcscat(open_cmd, temp_exe);
        wcscat(open_cmd, L"\" \"%1\"");

        static const BYTE k_blob_bytes[4] = {0x11, 0x22, 0x33, 0x44};
        if (!reg_set_sz(HKEY_CURRENT_USER, k_reg_key, L"FriendlyTypeName", L"Guest226 Friendly") ||
            !reg_set_sz(HKEY_CURRENT_USER, L"PortElem226GuestKey\\DefaultIcon", NULL, L"guest226.dll,-7") ||
            !reg_set_sz(HKEY_CURRENT_USER, L"PortElem226GuestKey\\Clsid", NULL, L"{A1B2C3D4-1122-3344-5566-778899AABBCC}") ||
            !reg_set_sz(HKEY_CURRENT_USER, L"PortElem226GuestKey\\ShellEx\\{22222222-2222-2222-2222-222222222222}", NULL, L"{DEADBEEF-1234-5678-9ABC-DEF012345678}") ||
            !reg_set_dword(HKEY_CURRENT_USER, k_reg_key, L"EditFlags", 0x00050009u) ||
            !reg_set_binary(HKEY_CURRENT_USER, k_reg_key, L"RawData", k_blob_bytes, sizeof(k_blob_bytes)) ||
            !reg_set_sz(HKEY_CURRENT_USER, L"PortElem226GuestKey\\shell", NULL, L"open") ||
            !reg_set_sz(HKEY_CURRENT_USER, L"PortElem226GuestKey\\shell\\open\\command", NULL, open_cmd) ||
            !reg_set_sz(HKEY_CURRENT_USER, L"PortElem226GuestKey\\shell\\runas\\command", NULL, L"\"C:\\Bin\\elev226.exe\" \"%1\"")) {
            goto cleanup;
        }

        if (g_reg_open_w(HKEY_CURRENT_USER, k_reg_key, 0, KEY_READ, &opened_key) != 0 || !opened_key)
            goto cleanup;

        void *ae = NULL;
        if (p765(&k_clsid_shell, opened_key, &k_iid_iassoc_elem, &ae) != S_OK || !ae) goto cleanup;
        g_reg_close(opened_key);
        opened_key = NULL;

        void **avt = *(void ***)ae;
        LPWSTR s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQNS_FRIENDLYTYPENAME, NULL, &s) != S_OK || !s ||
            wcscmp(s, L"Guest226 Friendly") != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQNS_DEFAULTICON, NULL, &s) != S_OK || !s ||
            wcscmp(s, L"guest226.dll,-7") != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        DWORD dw = 0;
        if (((pfn_ae_qdw)avt[4])(ae, AQ_DIRECT, L"EditFlags", &dw) != S_OK || dw != 0x00050009u) {
            com_release(ae);
            goto cleanup;
        }

        GUID g;
        memset(&g, 0, sizeof(g));
        if (((pfn_ae_qguid)avt[5])(ae, AQNS_CLSID, NULL, &g) != S_OK || !guid_eq(&g, &k_handler_guid)) {
            com_release(ae);
            goto cleanup;
        }
        memset(&g, 0, sizeof(g));
        if (((pfn_ae_qguid)avt[5])(ae, AQNS_SHELLEX, L"{22222222-2222-2222-2222-222222222222}", &g) != S_OK ||
            !guid_eq(&g, &k_shellex_guid)) {
            com_release(ae);
            goto cleanup;
        }

        if (((pfn_ae_qexists)avt[6])(ae, AQ_DIRECT, L"EditFlags") != S_OK ||
            ((pfn_ae_qexists)avt[6])(ae, AQ_DIRECT, L"MissingValue226") != HR_NO_ASSOCIATION) {
            com_release(ae);
            goto cleanup;
        }

        void *blob = NULL;
        if (((pfn_ae_qdirect)avt[7])(ae, AQ_DIRECT, L"RawData", &blob) != S_OK || !blob) {
            com_release(ae);
            goto cleanup;
        }
        DWORD b_flags = 0, b_len = 0;
        memcpy(&b_flags, (BYTE *)blob, 4);
        memcpy(&b_len, (BYTE *)blob + 4, 4);
        int blob_ok = (b_flags == REG_BINARY && b_len == 4 &&
                       memcmp((BYTE *)blob + 8, k_blob_bytes, 4) == 0);
        g_co_task_free(blob);
        if (!blob_ok) {
            com_release(ae);
            goto cleanup;
        }

        // Default verb queries (NULL extra -> "open").
        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_COMMAND, NULL, &s) != S_OK || !s ||
            wcscmp(s, open_cmd) != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_APPLICATION_PATH, NULL, &s) != S_OK || !s ||
            !wcs_ieq(s, temp_exe)) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_DDEAPPLICATION, NULL, &s) != S_OK || !s ||
            !wcs_ieq(s, L"guest226")) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        // Nonexistent quoted command fails AQVS_APPLICATION_PATH, succeeds AQVS_APPLICATION_ICON.
        s = (LPWSTR)(uintptr_t)0x1234;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_APPLICATION_PATH, L"runas", &s) >= 0 || s != NULL) {
            if (s && s != (LPWSTR)(uintptr_t)0x1234) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_APPLICATION_ICON, L"runas", &s) != S_OK || !s ||
            !wcs_ieq(s, L"C:\\Bin\\elev226.exe")) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_DDETOPIC, NULL, &s) != S_OK || !s ||
            wcscmp(s, L"System") != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_VERB, NULL, &s) != S_OK || !s ||
            wcscmp(s, L"open") != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        // runas implies Elevate + IsolatedCommand fallback.
        s = NULL;
        if (((pfn_ae_qexists)avt[6])(ae, AQVS_ELEVATE, L"runas") != S_OK ||
            ((pfn_ae_qstr)avt[3])(ae, AQVS_ISOLATED_COMMAND, L"runas", &s) != S_OK || !s ||
            wcscmp(s, L"\"C:\\Bin\\elev226.exe\" \"%1\"") != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            goto cleanup;
        }
        g_co_task_free(s);

        // Missing verb must fail with ERROR_NO_ASSOCIATION and must not create a key.
        s = (LPWSTR)(uintptr_t)0x1234;
        if (((pfn_ae_qstr)avt[3])(ae, AQVS_COMMAND, L"ghostverb226", &s) != HR_NO_ASSOCIATION ||
            s != NULL ||
            reg_subkey_exists(HKEY_CURRENT_USER, L"PortElem226GuestKey\\shell\\ghostverb226")) {
            com_release(ae);
            goto cleanup;
        }

        // QueryObject(AQVO_SHELLVERB_DELEGATE) -> verb element -> QueryObject(AQVO_PARENT) -> parent identity.
        void *verb_ae = NULL;
        if (((pfn_ae_qobj)avt[8])(ae, AQVO_SHELLVERB_DELEGATE, L"open", &k_iid_iassoc_elem, &verb_ae) != S_OK ||
            !verb_ae) {
            com_release(ae);
            goto cleanup;
        }
        void *verb_ps2 = (void *)(uintptr_t)0x1234;
        if (com_qi(verb_ae, &k_iid_ipersist_str2, &verb_ps2) != E_NOINTERFACE || verb_ps2 != NULL) {
            com_release(verb_ae);
            com_release(ae);
            goto cleanup;
        }
        void *parent_unk = NULL, *ae_unk = NULL;
        void **vvt = *(void ***)verb_ae;
        if (((pfn_ae_qobj)vvt[8])(verb_ae, AQVO_PARENT, NULL, &k_iid_iunknown, &parent_unk) != S_OK ||
            com_qi(ae, &k_iid_iunknown, &ae_unk) != S_OK ||
            parent_unk != ae_unk) {
            if (parent_unk) com_release(parent_unk);
            if (ae_unk) com_release(ae_unk);
            com_release(verb_ae);
            com_release(ae);
            goto cleanup;
        }
        com_release(parent_unk);
        com_release(ae_unk);
        com_release(verb_ae);

        // GetSource works, and second SetSource returns E_UNEXPECTED.
        void *owqs = NULL, *qs = NULL;
        if (com_qi(ae, &k_iid_iobj_with_qs, &owqs) != S_OK || !owqs) {
            com_release(ae);
            goto cleanup;
        }
        void **qvt = *(void ***)owqs;
        if (((pfn_owqs_get_source)qvt[4])(owqs, &k_iid_iquery_source, &qs) != S_OK || !qs) {
            com_release(owqs);
            com_release(ae);
            goto cleanup;
        }
        if (((pfn_owqs_set_source)qvt[3])(owqs, qs) != HR_E_UNEXPECTED) {
            com_release(qs);
            com_release(owqs);
            com_release(ae);
            goto cleanup;
        }
        com_release(qs);
        com_release(owqs);
        if (com_release(ae) != 0) goto cleanup;
    }

    // -----------------------------------------------------------------------
    // 4. Key-based registry resolution across specialized element CLSIDs
    // -----------------------------------------------------------------------
    {
        if (!reg_set_sz(HKEY_CLASSES_ROOT, k_ext, NULL, k_prog_old) ||
            !reg_set_sz(HKEY_CLASSES_ROOT, L"PortElem226Guest.Old\\CurVer", NULL, k_prog_new) ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_prog_new, L"FriendlyTypeName", L"Guest CurVer Type") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, L"PortElem226Guest.New\\shell\\open\\command", NULL, L"\"C:\\Bin\\cv226.exe\" \"%1\"") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_app_sub, L"FriendlyAppName", L"Guest App 226") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_clsid_sub, L"FriendlyTypeName", L"Guest Clsid 226") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_sys_sub, L"FriendlyTypeName", L"Guest Sys 226") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_kind_sub, L"FriendlyTypeName", L"Guest Kind 226") ||
            !reg_set_sz(HKEY_CURRENT_USER, k_loc_sub, L"FriendlyTypeName", L"Guest Loc 226") ||
            !reg_set_sz(HKEY_CURRENT_USER, k_client_base, NULL, L"GuestMailer") ||
            !reg_set_sz(HKEY_CURRENT_USER, k_client_sub, L"LocalizedString", L"Guest Mailer 226") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_proto, L"FriendlyTypeName", L"Guest Proto 226") ||
            !reg_set_sz(HKEY_CLASSES_ROOT, k_fixed_file, L"FriendlyTypeName", L"Guest Fixed File")) {
            goto cleanup;
        }

        // Progid extension with CurVer redirect + AQE_ISDEFAULT / AQE_ISUSERDEFAULT.
        void *ps2 = NULL;
        if (p764(&k_clsid_progid, &k_iid_ipersist_str2, &ps2) != S_OK || !ps2) goto cleanup;
        void **pvt = *(void ***)ps2;
        if (((pfn_ps2_set_str)pvt[4])(ps2, k_ext) != S_OK) {
            com_release(ps2);
            goto cleanup;
        }
        LPWSTR got_key = NULL;
        if (((pfn_ps2_get_str)pvt[5])(ps2, &got_key) != S_OK || !got_key ||
            wcscmp(got_key, k_ext) != 0) {
            if (got_key) g_co_task_free(got_key);
            com_release(ps2);
            goto cleanup;
        }
        g_co_task_free(got_key);

        void *ae = NULL;
        if (com_qi(ps2, &k_iid_iassoc_elem, &ae) != S_OK || !ae) {
            com_release(ps2);
            goto cleanup;
        }
        void **avt = *(void ***)ae;
        LPWSTR s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQNS_FRIENDLYTYPENAME, NULL, &s) != S_OK || !s ||
            wcscmp(s, L"Guest CurVer Type") != 0 ||
            ((pfn_ae_qexists)avt[6])(ae, AQE_ISDEFAULT, NULL) != S_OK ||
            ((pfn_ae_qexists)avt[6])(ae, AQE_ISUSERDEFAULT, NULL) != S_FALSE) {
            if (s) g_co_task_free(s);
            com_release(ae);
            com_release(ps2);
            goto cleanup;
        }
        g_co_task_free(s);
        com_release(ae);
        if (com_release(ps2) != 0) goto cleanup;

        // ProgidIgnoreUnknown rejects missing extension.
        void *ign = NULL;
        if (p764(&k_clsid_progid_ignore, &k_iid_iinit_assoc, &ign) != S_OK || !ign) goto cleanup;
        if (((pfn_init_set_key)(*(void ***)ign)[5])(ign, L".missing226guest") != HR_NO_ASSOCIATION) {
            com_release(ign);
            goto cleanup;
        }
        if (com_release(ign) != 0) goto cleanup;

        if (!check_elem_key_string(p764, &k_clsid_application, L"C:\\Apps\\elem226guest", AQVS_APP_FRIENDLYNAME, L"Guest App 226") ||
            !check_elem_key_string(p764, &k_clsid_clsid, k_clsid_id, AQNS_FRIENDLYTYPENAME, L"Guest Clsid 226") ||
            !check_elem_key_string(p764, &k_clsid_system, L".elem226gsys", AQNS_FRIENDLYTYPENAME, L"Guest Sys 226") ||
            !check_elem_key_string(p764, &k_clsid_kind, L"elem226gkind", AQNS_FRIENDLYTYPENAME, L"Guest Kind 226") ||
            !check_elem_key_string(p764, &k_clsid_location, k_loc_sub, AQNS_FRIENDLYTYPENAME, L"Guest Loc 226") ||
            !check_elem_key_string(p764, &k_clsid_client, L"Elem226GuestMail", AQNS_FRIENDLYTYPENAME, L"Guest Mailer 226") ||
            !check_elem_key_string(p764, &k_clsid_protocol, k_proto, AQVS_PROTOCOL, L"elem226gproto:") ||
            !check_elem_key_string(p764, &k_clsid_fixed_file, k_fixed_file, AQVS_PROTOCOL, L"file:")) {
            goto cleanup;
        }
    }

    // -----------------------------------------------------------------------
    // 5. Guest custom IQuerySource callback + mid-session vtable tamper guard
    // -----------------------------------------------------------------------
    {
        memset(g_mock_qs_vtbl_good, 0, sizeof(g_mock_qs_vtbl_good));
        g_mock_qs_vtbl_good[0] = (void *)(uintptr_t)gqs_qi;
        g_mock_qs_vtbl_good[1] = (void *)(uintptr_t)gqs_addref;
        g_mock_qs_vtbl_good[2] = (void *)(uintptr_t)gqs_release;
        g_mock_qs_vtbl_good[4] = (void *)(uintptr_t)gqs_query_str;
        memcpy(g_mock_qs_vtbl_bad, g_mock_qs_vtbl_good, sizeof(g_mock_qs_vtbl_good));
        g_mock_qs_vtbl_bad[4] = (void *)&g_non_exec_sentinel;

        guest_mock_qs *mqs = (guest_mock_qs *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*mqs));
        if (!mqs) goto cleanup;
        mqs->vtbl = g_mock_qs_vtbl_good;
        mqs->refs = 1;
        InterlockedIncrement(&g_live_mock_qs);

        void *owqs = NULL;
        if (p764(&k_clsid_shell, &k_iid_iobj_with_qs, &owqs) != S_OK || !owqs) {
            gqs_release(mqs);
            goto cleanup;
        }
        if (((pfn_owqs_set_source)(*(void ***)owqs)[3])(owqs, mqs) != S_OK) {
            com_release(owqs);
            gqs_release(mqs);
            goto cleanup;
        }
        gqs_release(mqs); // Element now owns the sole reference.

        void *ae = NULL;
        if (com_qi(owqs, &k_iid_iassoc_elem, &ae) != S_OK || !ae) {
            com_release(owqs);
            goto cleanup;
        }
        void **avt = *(void ***)ae;
        LPWSTR s = NULL;
        if (((pfn_ae_qstr)avt[3])(ae, AQ_DIRECT, L"Any", &s) != S_OK || !s ||
            wcscmp(s, L"GuestMockSourceString") != 0) {
            if (s) g_co_task_free(s);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        g_co_task_free(s);

        // Second call must revalidate slot 4 and reject the non-executable target with E_POINTER.
        s = (LPWSTR)(uintptr_t)0x1234;
        if (((pfn_ae_qstr)avt[3])(ae, AQ_DIRECT, L"Any", &s) != E_POINTER || s != NULL) {
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }

        com_release(ae);
        if (com_release(owqs) != 0 || g_live_mock_qs != 0) goto cleanup;
    }

    // -----------------------------------------------------------------------
    // 6. Forged pointers, output aliasing, reentrant release/protect/recursion
    // -----------------------------------------------------------------------
    {
        memset(g_re_qs_vtbl, 0, sizeof(g_re_qs_vtbl));
        g_re_qs_vtbl[0]  = (void *)(uintptr_t)greqs_qi;
        g_re_qs_vtbl[1]  = (void *)(uintptr_t)greqs_addref;
        g_re_qs_vtbl[2]  = (void *)(uintptr_t)greqs_release;
        g_re_qs_vtbl[4]  = (void *)(uintptr_t)greqs_query_str;
        g_re_qs_vtbl[10] = (void *)(uintptr_t)greqs_open_source;

        guest_reentrant_qs *rqs = (guest_reentrant_qs *)HeapAlloc(
            GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*rqs));
        if (!rqs) goto cleanup;
        rqs->vtbl = g_re_qs_vtbl;
        rqs->refs = 1;
        InterlockedIncrement(&g_live_re_qs);

        void *owqs = NULL, *ae = NULL, *init = NULL, *verb_ae = NULL;
        if (p764(&k_clsid_shell, &k_iid_iobj_with_qs, &owqs) != S_OK || !owqs) {
            greqs_release(rqs);
            goto cleanup;
        }
        // Self-referential SetSource must be rejected cleanly.
        if (((pfn_owqs_set_source)(*(void ***)owqs)[3])(owqs, owqs) != E_INVALIDARG) {
            com_release(owqs);
            greqs_release(rqs);
            goto cleanup;
        }
        if (((pfn_owqs_set_source)(*(void ***)owqs)[3])(owqs, rqs) != S_OK) {
            com_release(owqs);
            greqs_release(rqs);
            goto cleanup;
        }
        greqs_release(rqs); // owqs now owns rqs

        if (com_qi(owqs, &k_iid_iassoc_elem, &ae) != S_OK || !ae ||
            com_qi(owqs, &k_iid_iinit_assoc, &init) != S_OK || !init) {
            if (init) com_release(init);
            if (ae) com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        if (((pfn_ae_qobj)(*(void ***)ae)[8])(
                ae, AQVO_SHELLVERB_DELEGATE, L"open", &k_iid_iassoc_elem, &verb_ae) != S_OK ||
            !verb_ae) {
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }

        // (a) Forged stack element & verb headers rejected without dereference.
        void *forged_elem[5] = { *(void **)owqs, *(void **)ae, NULL, *(void **)init, NULL };
        void *tmp = (void *)(uintptr_t)0x1234;
        LPWSTR s = (LPWSTR)(uintptr_t)0x1234;
        if (com_qi(&forged_elem[0], &k_iid_iunknown, &tmp) != E_POINTER || tmp != NULL ||
            com_addref(&forged_elem[0]) != 0 || com_release(&forged_elem[0]) != 0 ||
            ((pfn_ae_qstr)(*(void ***)&forged_elem[1])[3])(&forged_elem[1], AQ_DIRECT, L"X", &s) != E_POINTER ||
            s != NULL) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        void *forged_verb[2] = { NULL, *(void **)verb_ae };
        tmp = (void *)(uintptr_t)0x1234;
        if (com_qi(&forged_verb[1], &k_iid_iunknown, &tmp) != E_POINTER || tmp != NULL ||
            com_addref(&forged_verb[1]) != 0 || com_release(&forged_verb[1]) != 0) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }

        // (b) Output aliasing against live ELEMENTS / VERBS headers rejected without corruption.
        void *orig_ae_vt = *(void **)ae;
        void *orig_verb_vt = *(void **)verb_ae;
        if (p764(&k_clsid_shell, &k_iid_iassoc_elem, (void **)ae) != E_POINTER ||
            com_qi(ae, &k_iid_iunknown, (void **)ae) != E_POINTER ||
            com_qi(ae, &k_iid_iunknown, (void **)verb_ae) != E_POINTER ||
            com_qi(verb_ae, &k_iid_iunknown, (void **)verb_ae) != E_POINTER ||
            com_qi(verb_ae, &k_iid_iunknown, (void **)owqs) != E_POINTER ||
            ((pfn_ae_qstr)(*(void ***)ae)[3])(ae, AQ_DIRECT, L"X", (LPWSTR *)ae) != E_POINTER ||
            ((pfn_ae_qstr)(*(void ***)verb_ae)[3])(verb_ae, AQ_DIRECT, L"X", (LPWSTR *)verb_ae) != E_POINTER ||
            *(void **)ae != orig_ae_vt || *(void **)verb_ae != orig_verb_vt) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }

        // Input/output aliasing (riid == ppv in valid buffer) snapshots riid before zeroing.
        GUID alias_buf = k_iid_iassoc_elem;
        if (com_qi(owqs, &alias_buf, (void **)&alias_buf) != S_OK) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        void *aliased_ae = NULL;
        memcpy(&aliased_ae, &alias_buf, sizeof(aliased_ae));
        if (aliased_ae != ae) {
            if (aliased_ae) com_release(aliased_ae);
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        com_release(aliased_ae);

        // (c) Reentrant SetFlags/GetFlags + nested QueryString (no lock held across callback).
        rqs->target_ae = ae;
        rqs->target_init = init;
        rqs->mode = 1;
        s = NULL;
        if (((pfn_ae_qstr)(*(void ***)ae)[3])(ae, AQ_DIRECT, L"A", &s) != S_OK || !s ||
            wcscmp(s, L"GuestReOuter") != 0 || rqs->observed_flags != 0x2468ACE0u) {
            if (s) g_co_task_free(s);
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        g_co_task_free(s);

        // (d) Reentrant VirtualProtect(PAGE_NOACCESS) on output pointer rejected after reentry.
        re_out_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if (!re_out_page) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        rqs->protect_page = re_out_page;
        rqs->mode = 3;
        if (((pfn_ae_qstr)(*(void ***)ae)[3])(ae, AQ_DIRECT, L"P", (LPWSTR *)re_out_page) != E_POINTER) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        VirtualFree(re_out_page, 0, MEM_RELEASE);
        re_out_page = NULL;

        // (e) Unbounded recursive QueryString bounded cleanly at depth 16.
        rqs->target_ae = ae;
        rqs->depth_hits = 0;
        rqs->mode = 4;
        s = (LPWSTR)(uintptr_t)0x1234;
        if (((pfn_ae_qstr)(*(void ***)ae)[3])(ae, AQ_DIRECT, L"R", &s) != E_FAIL ||
            s != NULL || rqs->depth_hits != 16) {
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        rqs->mode = 0;
        s = NULL;
        if (((pfn_ae_qstr)(*(void ***)ae)[3])(ae, AQ_DIRECT, L"OK", &s) != S_OK || !s ||
            wcscmp(s, L"GuestReNormal") != 0) {
            if (s) g_co_task_free(s);
            com_release(verb_ae);
            com_release(init);
            com_release(ae);
            com_release(owqs);
            goto cleanup;
        }
        g_co_task_free(s);

        // (f) Reentrant Release dropping last external ref of verb_ae (and cascading parent).
        com_release(init);
        com_release(ae);
        com_release(owqs);
        rqs->target_ae = verb_ae;
        rqs->mode = 2;
        s = NULL;
        if (((pfn_ae_qstr)(*(void ***)verb_ae)[3])(verb_ae, AQ_DIRECT, L"V", &s) != S_OK || !s ||
            wcscmp(s, L"GuestReSurvived") != 0 || g_live_re_qs != 0) {
            if (s) g_co_task_free(s);
            goto cleanup;
        }
        g_co_task_free(s);

        // (g) Reentrant SetSource inside AddRef: no deadlock, outer returns E_UNEXPECTED.
        guest_reentrant_qs *rqs_a = (guest_reentrant_qs *)HeapAlloc(
            GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*rqs_a));
        guest_reentrant_qs *rqs_b = (guest_reentrant_qs *)HeapAlloc(
            GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*rqs_b));
        if (!rqs_a || !rqs_b) {
            if (rqs_a) HeapFree(GetProcessHeap(), 0, rqs_a);
            if (rqs_b) HeapFree(GetProcessHeap(), 0, rqs_b);
            goto cleanup;
        }
        rqs_a->vtbl = g_re_qs_vtbl; rqs_a->refs = 1; InterlockedIncrement(&g_live_re_qs);
        rqs_b->vtbl = g_re_qs_vtbl; rqs_b->refs = 1; InterlockedIncrement(&g_live_re_qs);
        void *owqs_s = NULL;
        if (p764(&k_clsid_shell, &k_iid_iobj_with_qs, &owqs_s) != S_OK || !owqs_s) {
            greqs_release(rqs_a);
            greqs_release(rqs_b);
            goto cleanup;
        }
        rqs_a->target_owqs = owqs_s;
        rqs_a->alt_source = rqs_b;
        rqs_a->mode = 5;
        HRESULT set_hr = ((pfn_owqs_set_source)(*(void ***)owqs_s)[3])(owqs_s, rqs_a);
        int inner_ok = rqs_a->addref_inner_ok;
        greqs_release(rqs_a);
        greqs_release(rqs_b);
        ULONG rem_s = com_release(owqs_s);
        if (set_hr != HR_E_UNEXPECTED || !inner_ok || rem_s != 0 || g_live_re_qs != 0) goto cleanup;
    }

    rc = 0;

cleanup:
    if (re_out_page) VirtualFree(re_out_page, 0, MEM_RELEASE);
    if (opened_key) g_reg_close(opened_key);
    if (temp_exe[0]) DeleteFileW(temp_exe);
    g_reg_del_tree_w(HKEY_CURRENT_USER, k_reg_key);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_ext);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_prog_old);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_prog_new);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_app_sub);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_clsid_sub);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_sys_sub);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_kind_sub);
    g_reg_del_tree_w(HKEY_CURRENT_USER, k_loc_sub);
    g_reg_del_tree_w(HKEY_CURRENT_USER, k_client_base);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_proto);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_fixed_file);
    VirtualFree(guard_buf, 0, MEM_RELEASE);
    if (rc != 0) {
        fprintf(stderr, "FAIL: zero_element226 failed (g_live_mock_qs=%ld, g_live_re_qs=%ld)\n",
                (long)g_live_mock_qs, (long)g_live_re_qs);
        return 1;
    }
    puts("PASS zero_element226");
    return 0;
}
