// Dynamic Win64 guest checks for windows.storage.dll container-settings change
// notifications and library-item shell notifications:
// - RegisterChangeNotifications (Wine ord #10, Win11 ord #60, RVA 0x4b1ee0)
// - UnregisterChangeNotifications (Wine ord #11, Win11 ord #73, RVA 0x4b2290)
// - SendNotificationsForLibraryItem (Win11 ord #575, RVA 0x2029a0)
// ABI and behavior verified read-only against retail x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

typedef HRESULT (WINAPI *pfn_settings_change_cb)(
    LPCWSTR provider_name, void *user_sid, DWORD cb_data, BYTE *pb_data);
typedef HRESULT (WINAPI *pfn_register_change_notifications)(
    LPCWSTR provider_name, pfn_settings_change_cb callback);
typedef HRESULT (WINAPI *pfn_unregister_change_notifications)(LPCWSTR provider_name);
typedef void (WINAPI *pfn_send_notifications_for_library_item)(DWORD flags, void *psi);

typedef BOOL (WINAPI *pfn_open_process_token)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *pfn_get_token_info)(HANDLE, DWORD, LPVOID, DWORD, PDWORD);
typedef BOOL (WINAPI *pfn_convert_sid_to_str_w)(PSID, LPWSTR *);
typedef BOOL (WINAPI *pfn_equal_sid)(PSID, PSID);
typedef DWORD (WINAPI *pfn_get_length_sid)(PSID);
typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_val_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

typedef HRESULT (WINAPI *pfn_sh_create_from_parsing)(LPCWSTR, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_sh_get_idlist_from_obj)(void *, void **);
typedef BOOL (WINAPI *pfn_sh_get_path_from_idlist_w)(const void *, LPWSTR);
typedef ULONG (WINAPI *pfn_sh_change_notify_register)(
    HWND, int, LONG, UINT, int, const void *);
typedef BOOL (WINAPI *pfn_sh_change_notify_deregister)(ULONG);
typedef HANDLE (WINAPI *pfn_sh_change_notif_lock)(HANDLE, DWORD, void ***, LONG *);
typedef BOOL (WINAPI *pfn_sh_change_notif_unlock)(HANDLE);
typedef void *(WINAPI *pfn_co_task_mem_alloc)(SIZE_T);
typedef void (WINAPI *pfn_co_task_mem_free)(void *);

static const GUID k_iid_ishell_item = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ipersist_idlist = {
    0x1079ACFCu, 0x29BDu, 0x11D3u, {0x8E, 0x0D, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_bhid_sfobject = {
    0x3981E224u, 0xF559u, 0x11D3u, {0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_iidentity_name = {
    0x7D903FCAu, 0xD6F9u, 0x4810u, {0x83, 0x32, 0x94, 0x6C, 0x01, 0x77, 0xE2, 0x47}};
static const GUID k_iid_iparent_and_item = {
    0xB3A4B685u, 0xB685u, 0x4805u, {0x99, 0xD9, 0x5D, 0xEA, 0xD2, 0x87, 0x32, 0x36}};
static const GUID k_iid_view_conv = {
    0x50BC72DAu, 0x9633u, 0x47CBu, {0x80, 0xAC, 0x72, 0x76, 0x61, 0xFB, 0x9B, 0x9F}};
static const GUID k_iid_nav_conv = {
    0x51737562u, 0x4F12u, 0x4B7Au, {0xA3, 0xA0, 0x6E, 0x9E, 0xFE, 0x46, 0x5E, 0x1E}};
static const GUID k_iid_loc_type = {
    0x6A9D9026u, 0x0E6Eu, 0x464Cu, {0xB0, 0x00, 0x42, 0xEC, 0xC0, 0x7D, 0xE6, 0x73}};

static const WCHAR k_provider_name[] = L"KnownFoldersSettingsProvider";
static const WCHAR k_user_shell_folders[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
static const WCHAR k_test_val_name[] = L"ZeroNotify71TestValue";

#define SHCNE_CREATE_VAL 0x00000002L
#define SHCNE_MKDIR_VAL 0x00000008L
#define SHCNE_UPDATEDIR_VAL 0x00001000L
#define SFGAO_STREAM_VAL 0x00400000u
#define SLTIF_ITEM_CREATED_VAL 2u
#define WM_NOTIFY71 (WM_APP + 71)
#define GUARD_STRIDE 0x4000u

static pfn_unregister_change_notifications g_unreg;
static pfn_equal_sid g_equal_sid;
static pfn_get_length_sid g_get_length_sid;
static pfn_sh_get_idlist_from_obj g_sh_get_idlist;
static pfn_sh_get_path_from_idlist_w g_sh_get_path;
static pfn_sh_change_notif_lock g_sh_lock;
static pfn_sh_change_notif_unlock g_sh_unlock;
static pfn_co_task_mem_alloc g_co_alloc;

static BYTE g_expected_sid[128];
static HANDLE g_cb_event;
static DWORD g_main_tid;
static volatile LONG g_cb_tag;
static volatile LONG g_cb_count;
static volatile LONG g_cb_ok;
static volatile LONG g_self_unreg;

static HRESULT WINAPI record_cb(
    LONG tag, LPCWSTR provider_name, void *user_sid, DWORD cb_data, BYTE *pb_data) {
    BOOL ok = (provider_name != NULL) && (wcscmp(provider_name, k_provider_name) == 0)
        && (user_sid != NULL) && (g_equal_sid(user_sid, g_expected_sid) == TRUE)
        && (cb_data == 0u) && (pb_data == NULL)
        && (GetCurrentThreadId() != g_main_tid);
    if (InterlockedExchange(&g_self_unreg, 0) != 0) {
        if (g_unreg(k_provider_name) != S_OK) {
            ok = FALSE;
        }
    }
    InterlockedExchange(&g_cb_tag, tag);
    InterlockedExchange(&g_cb_ok, ok ? 1 : 0);
    InterlockedIncrement(&g_cb_count);
    SetEvent(g_cb_event);
    return S_OK;
}

static HRESULT WINAPI cb_one(LPCWSTR name, void *sid, DWORD cb, BYTE *pb) {
    return record_cb(1, name, sid, cb, pb);
}

static HRESULT WINAPI cb_two(LPCWSTR name, void *sid, DWORD cb, BYTE *pb) {
    return record_cb(2, name, sid, cb, pb);
}

// ---------------------------------------------------------------------------
// Shell notification listener window
// ---------------------------------------------------------------------------

typedef struct {
    LONG event;
    WCHAR path[MAX_PATH];
} notify_record_t;

static notify_record_t g_events[16];
static int g_event_count;

static LRESULT CALLBACK notify_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NOTIFY71) {
        void **pair = NULL;
        LONG ev = 0;
        HANDLE lock = g_sh_lock((HANDLE)wp, (DWORD)lp, &pair, &ev);
        if (lock != NULL) {
            if (g_event_count < 16) {
                g_events[g_event_count].event = ev;
                g_events[g_event_count].path[0] = 0;
                if (pair != NULL && pair[0] != NULL) {
                    g_sh_get_path(pair[0], g_events[g_event_count].path);
                }
                g_event_count++;
            }
            g_sh_unlock(lock);
        }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

// ---------------------------------------------------------------------------
// Minimal guest COM mocks for SendNotificationsForLibraryItem
// ---------------------------------------------------------------------------

static BOOL guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

typedef ULONG (WINAPI *pfn_com_addref)(void *);
typedef ULONG (WINAPI *pfn_com_release)(void *);

static ULONG com_addref(void *obj) {
    void **vtbl = *(void ***)obj;
    return ((pfn_com_addref)vtbl[1])(obj);
}

static ULONG com_release(void *obj) {
    void **vtbl = *(void ***)obj;
    return ((pfn_com_release)vtbl[2])(obj);
}

// Mock converter (supports IID_VIEW_CONV or IID_NAV_CONV + IID_LOC_TYPE)
typedef struct mock_conv_s {
    void **vtbl;
    LONG refs;
    GUID expected_iid;
    DWORD loc_type;
    void *target_item;
    const BYTE *want_pidl;
    size_t want_pidl_len;
    LONG *convert_calls;
} mock_conv_t;

static HRESULT WINAPI mconv_qi(void *self, const GUID *riid, void **ppv) {
    mock_conv_t *m = (mock_conv_t *)self;
    *ppv = NULL;
    if (guid_eq(riid, &m->expected_iid) || guid_eq(riid, &k_iid_loc_type)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mconv_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_conv_t *)self)->refs);
}

static ULONG WINAPI mconv_release(void *self) {
    mock_conv_t *m = (mock_conv_t *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        if (m->target_item) {
            com_release(m->target_item);
        }
        free(m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI mconv_convert(
    void *self, const BYTE *pidl_rel, BOOL force, const GUID *riid, void **ppv) {
    mock_conv_t *m = (mock_conv_t *)self;
    *ppv = NULL;
    if (!force || !guid_eq(riid, &k_iid_ishell_item)) {
        return E_INVALIDARG;
    }
    if (m->want_pidl != NULL) {
        if (pidl_rel == NULL || memcmp(pidl_rel, m->want_pidl, m->want_pidl_len) != 0) {
            return E_INVALIDARG;
        }
    }
    if (m->convert_calls) {
        InterlockedIncrement(m->convert_calls);
    }
    com_addref(m->target_item);
    *ppv = m->target_item;
    return S_OK;
}

static HRESULT WINAPI mconv_get_loc_type(void *self, DWORD *out) {
    *out = ((mock_conv_t *)self)->loc_type;
    return S_OK;
}

static void *g_conv_vtbl[5] = {
    (void *)mconv_qi,
    (void *)mconv_addref,
    (void *)mconv_release,
    (void *)mconv_convert,
    (void *)mconv_get_loc_type,
};

static void *make_conv(
    const GUID *iid,
    DWORD loc_type,
    void *target,
    const BYTE *want_pidl,
    size_t want_pidl_len,
    LONG *calls) {
    mock_conv_t *m = (mock_conv_t *)calloc(1, sizeof(*m));
    if (!m) {
        return NULL;
    }
    m->vtbl = g_conv_vtbl;
    m->refs = 1;
    m->expected_iid = *iid;
    m->loc_type = loc_type;
    m->target_item = target;
    com_addref(target);
    m->want_pidl = want_pidl;
    m->want_pidl_len = want_pidl_len;
    m->convert_calls = calls;
    return m;
}

// Mock IIdentityName (slot 3 GetItemIDList, slot 4 GetItem)
typedef struct {
    void **vtbl;
    LONG refs;
    void *inner;
} mock_ident_t;

static HRESULT WINAPI mident_qi(void *self, const GUID *riid, void **ppv) {
    mock_ident_t *m = (mock_ident_t *)self;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iidentity_name)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mident_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_ident_t *)self)->refs);
}

static ULONG WINAPI mident_release(void *self) {
    mock_ident_t *m = (mock_ident_t *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        if (m->inner) {
            com_release(m->inner);
        }
        free(m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI mident_unused(void *self, void **out) {
    (void)self;
    *out = NULL;
    return E_NOTIMPL;
}

static HRESULT WINAPI mident_get_item(void *self, void **out) {
    mock_ident_t *m = (mock_ident_t *)self;
    com_addref(m->inner);
    *out = m->inner;
    return S_OK;
}

static void *g_ident_vtbl[5] = {
    (void *)mident_qi,
    (void *)mident_addref,
    (void *)mident_release,
    (void *)mident_unused,
    (void *)mident_get_item,
};

static void *make_ident(void *inner) {
    mock_ident_t *m = (mock_ident_t *)calloc(1, sizeof(*m));
    if (!m) {
        return NULL;
    }
    m->vtbl = g_ident_vtbl;
    m->refs = 1;
    m->inner = inner;
    com_addref(inner);
    return m;
}

// Mock IParentAndItem (slot 3 SetParentAndItem, slot 4 GetParentAndItem)
typedef struct {
    void **vtbl;
    LONG refs;
    const BYTE *child;
    size_t child_len;
} mock_pai_t;

static HRESULT WINAPI mpai_qi(void *self, const GUID *riid, void **ppv) {
    mock_pai_t *m = (mock_pai_t *)self;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iparent_and_item)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mpai_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_pai_t *)self)->refs);
}

static ULONG WINAPI mpai_release(void *self) {
    mock_pai_t *m = (mock_pai_t *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        free(m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI mpai_set(void *self, const void *a, void *b, const void *c) {
    (void)self;
    (void)a;
    (void)b;
    (void)c;
    return E_NOTIMPL;
}

static HRESULT WINAPI mpai_get(void *self, void **p1, void **p2, void **pchild) {
    mock_pai_t *m = (mock_pai_t *)self;
    (void)p1;
    (void)p2;
    BYTE *buf = (BYTE *)g_co_alloc(m->child_len);
    if (!buf) {
        return E_OUTOFMEMORY;
    }
    memcpy(buf, m->child, m->child_len);
    *pchild = buf;
    return S_OK;
}

static void *g_pai_vtbl[5] = {
    (void *)mpai_qi,
    (void *)mpai_addref,
    (void *)mpai_release,
    (void *)mpai_set,
    (void *)mpai_get,
};

static void *make_pai(const BYTE *child, size_t len) {
    mock_pai_t *m = (mock_pai_t *)calloc(1, sizeof(*m));
    if (!m) {
        return NULL;
    }
    m->vtbl = g_pai_vtbl;
    m->refs = 1;
    m->child = child;
    m->child_len = len;
    return m;
}

// Mock IPersistIDList (slot 3 GetClassID, slot 4 SetIDList, slot 5 GetIDList)
typedef struct {
    void **vtbl;
    LONG refs;
    void *pidl_src;
} mock_persist_t;

static HRESULT WINAPI mper_qi(void *self, const GUID *riid, void **ppv) {
    mock_persist_t *m = (mock_persist_t *)self;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_ipersist_idlist)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mper_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_persist_t *)self)->refs);
}

static ULONG WINAPI mper_release(void *self) {
    mock_persist_t *m = (mock_persist_t *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        if (m->pidl_src) {
            com_release(m->pidl_src);
        }
        free(m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI mper_get_clsid(void *self, GUID *out) {
    (void)self;
    (void)out;
    return E_NOTIMPL;
}

static HRESULT WINAPI mper_set_idlist(void *self, const void *pidl) {
    (void)self;
    (void)pidl;
    return E_NOTIMPL;
}

static HRESULT WINAPI mper_get_idlist(void *self, void **ppidl) {
    return g_sh_get_idlist(((mock_persist_t *)self)->pidl_src, ppidl);
}

static void *g_persist_vtbl[6] = {
    (void *)mper_qi,
    (void *)mper_addref,
    (void *)mper_release,
    (void *)mper_get_clsid,
    (void *)mper_set_idlist,
    (void *)mper_get_idlist,
};

static void *make_persist(void *pidl_src) {
    mock_persist_t *m = (mock_persist_t *)calloc(1, sizeof(*m));
    if (!m) {
        return NULL;
    }
    m->vtbl = g_persist_vtbl;
    m->refs = 1;
    m->pidl_src = pidl_src;
    com_addref(pidl_src);
    return m;
}

// Mock IShellItem
typedef struct {
    void **vtbl;
    LONG refs;
    void *identity_target;
    void *parent_item;
    const BYTE *child_pidl;
    size_t child_pidl_len;
    void *pidl_src;
    void *view_target;
    void *nav_target;
    const BYTE *want_pidl;
    size_t want_pidl_len;
    DWORD loc_type;
    DWORD attrs;
    LONG *view_calls;
    LONG *nav_calls;
} mock_item_t;

static HRESULT WINAPI mitem_qi(void *self, const GUID *riid, void **ppv) {
    mock_item_t *m = (mock_item_t *)self;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_ishell_item)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    if (guid_eq(riid, &k_iid_iparent_and_item) && m->child_pidl != NULL) {
        *ppv = make_pai(m->child_pidl, m->child_pidl_len);
        return *ppv ? S_OK : E_OUTOFMEMORY;
    }
    if (guid_eq(riid, &k_iid_ipersist_idlist) && m->pidl_src != NULL) {
        *ppv = make_persist(m->pidl_src);
        return *ppv ? S_OK : E_OUTOFMEMORY;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mitem_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_item_t *)self)->refs);
}

static ULONG WINAPI mitem_release(void *self) {
    mock_item_t *m = (mock_item_t *)self;
    LONG r = InterlockedDecrement(&m->refs);
    if (r == 0) {
        if (m->identity_target) com_release(m->identity_target);
        if (m->parent_item) com_release(m->parent_item);
        if (m->pidl_src) com_release(m->pidl_src);
        if (m->view_target) com_release(m->view_target);
        if (m->nav_target) com_release(m->nav_target);
        free(m);
    }
    return (ULONG)r;
}

static HRESULT WINAPI mitem_bind(
    void *self, void *pbc, const GUID *bhid, const GUID *riid, void **ppv) {
    mock_item_t *m = (mock_item_t *)self;
    (void)pbc;
    *ppv = NULL;
    if (!guid_eq(bhid, &k_bhid_sfobject)) {
        return E_NOINTERFACE;
    }
    if (guid_eq(riid, &k_iid_iidentity_name) && m->identity_target) {
        *ppv = make_ident(m->identity_target);
        return *ppv ? S_OK : E_OUTOFMEMORY;
    }
    if (guid_eq(riid, &k_iid_view_conv) && m->view_target) {
        *ppv = make_conv(
            &k_iid_view_conv, m->loc_type, m->view_target, m->want_pidl, m->want_pidl_len,
            m->view_calls);
        return *ppv ? S_OK : E_OUTOFMEMORY;
    }
    if (guid_eq(riid, &k_iid_nav_conv) && m->nav_target) {
        *ppv = make_conv(
            &k_iid_nav_conv, m->loc_type, m->nav_target, m->want_pidl, m->want_pidl_len,
            m->nav_calls);
        return *ppv ? S_OK : E_OUTOFMEMORY;
    }
    return E_NOINTERFACE;
}

static HRESULT WINAPI mitem_get_parent(void *self, void **pp) {
    mock_item_t *m = (mock_item_t *)self;
    *pp = NULL;
    if (!m->parent_item) {
        return E_FAIL;
    }
    com_addref(m->parent_item);
    *pp = m->parent_item;
    return S_OK;
}

static HRESULT WINAPI mitem_get_name(void *self, DWORD sigdn, LPWSTR *out) {
    (void)self;
    (void)sigdn;
    *out = NULL;
    return E_NOTIMPL;
}

static HRESULT WINAPI mitem_get_attrs(void *self, DWORD mask, DWORD *out) {
    *out = ((mock_item_t *)self)->attrs & mask;
    return S_OK;
}

static void *g_item_vtbl[7] = {
    (void *)mitem_qi,
    (void *)mitem_addref,
    (void *)mitem_release,
    (void *)mitem_bind,
    (void *)mitem_get_parent,
    (void *)mitem_get_name,
    (void *)mitem_get_attrs,
};

static mock_item_t *make_item(void) {
    mock_item_t *m = (mock_item_t *)calloc(1, sizeof(*m));
    if (!m) {
        return NULL;
    }
    m->vtbl = g_item_vtbl;
    m->refs = 1;
    return m;
}

static void set_ref(void **slot, void *obj) {
    if (obj) {
        com_addref(obj);
    }
    *slot = obj;
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh = LoadLibraryW(L"shell32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ws && sh && adv && ole);
    typedef void (WINAPI *DeregisterWindowFn)(HWND);
    DeregisterWindowFn deregister_window =
        (DeregisterWindowFn)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(761));
    CHECK(deregister_window && !GetProcAddress(ws, "SHChangeNotifyDeregisterWindow"));
    deregister_window(NULL);

    pfn_register_change_notifications p_reg =
        (pfn_register_change_notifications)(void *)GetProcAddress(ws, "RegisterChangeNotifications");
    pfn_register_change_notifications p_reg_ord =
        (pfn_register_change_notifications)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)10);
    pfn_unregister_change_notifications p_unreg =
        (pfn_unregister_change_notifications)(void *)GetProcAddress(ws, "UnregisterChangeNotifications");
    pfn_unregister_change_notifications p_unreg_ord =
        (pfn_unregister_change_notifications)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)11);
    pfn_send_notifications_for_library_item p_send_lib =
        (pfn_send_notifications_for_library_item)(void *)GetProcAddress(
            ws, "SendNotificationsForLibraryItem");
    CHECK(p_reg && p_reg == p_reg_ord);
    CHECK(p_unreg && p_unreg == p_unreg_ord);
    CHECK(p_send_lib != NULL);
    g_unreg = p_unreg;

    pfn_open_process_token p_open_tok =
        (pfn_open_process_token)(void *)GetProcAddress(adv, "OpenProcessToken");
    pfn_get_token_info p_get_tok =
        (pfn_get_token_info)(void *)GetProcAddress(adv, "GetTokenInformation");
    pfn_convert_sid_to_str_w p_sid_str =
        (pfn_convert_sid_to_str_w)(void *)GetProcAddress(adv, "ConvertSidToStringSidW");
    g_equal_sid = (pfn_equal_sid)(void *)GetProcAddress(adv, "EqualSid");
    g_get_length_sid = (pfn_get_length_sid)(void *)GetProcAddress(adv, "GetLengthSid");
    pfn_reg_create_w p_reg_create =
        (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    pfn_reg_set_w p_reg_set =
        (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    pfn_reg_del_val_w p_reg_del =
        (pfn_reg_del_val_w)(void *)GetProcAddress(adv, "RegDeleteValueW");
    pfn_reg_close p_reg_close =
        (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(p_open_tok && p_get_tok && p_sid_str && g_equal_sid && g_get_length_sid);
    CHECK(p_reg_create && p_reg_set && p_reg_del && p_reg_close);

    pfn_sh_create_from_parsing p_sh_create =
        (pfn_sh_create_from_parsing)(void *)GetProcAddress(sh, "SHCreateItemFromParsingName");
    g_sh_get_idlist =
        (pfn_sh_get_idlist_from_obj)(void *)GetProcAddress(sh, "SHGetIDListFromObject");
    g_sh_get_path =
        (pfn_sh_get_path_from_idlist_w)(void *)GetProcAddress(sh, "SHGetPathFromIDListW");
    pfn_sh_change_notify_register p_sh_reg =
        (pfn_sh_change_notify_register)(void *)GetProcAddress(sh, "SHChangeNotifyRegister");
    pfn_sh_change_notify_deregister p_sh_dereg =
        (pfn_sh_change_notify_deregister)(void *)GetProcAddress(sh, "SHChangeNotifyDeregister");
    g_sh_lock =
        (pfn_sh_change_notif_lock)(void *)GetProcAddress(sh, "SHChangeNotification_Lock");
    g_sh_unlock =
        (pfn_sh_change_notif_unlock)(void *)GetProcAddress(sh, "SHChangeNotification_Unlock");
    g_co_alloc = (pfn_co_task_mem_alloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    pfn_co_task_mem_free p_co_free =
        (pfn_co_task_mem_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(p_sh_create && g_sh_get_idlist && g_sh_get_path && p_sh_reg && p_sh_dereg);
    CHECK(g_sh_lock && g_sh_unlock && g_co_alloc && p_co_free);

    // 1. RegisterChangeNotifications / UnregisterChangeNotifications validation & guard pages.
    BYTE data_stub[16] = {0x90};
    CHECK(p_reg(k_provider_name, NULL) == E_INVALIDARG);
    CHECK(p_reg(k_provider_name, (pfn_settings_change_cb)(void *)data_stub) == E_INVALIDARG);
    CHECK(p_reg(NULL, cb_one) == E_INVALIDARG);
    CHECK(p_reg(L"UnknownProvider", cb_one) == E_NOTIMPL);
    CHECK(p_reg(L"knownfolderssettingsprovider", cb_one) == E_NOTIMPL);
    CHECK(p_unreg(NULL) == E_INVALIDARG);
    CHECK(p_unreg(L"UnknownProvider") == E_NOTIMPL);
    CHECK(p_unreg(L"knownfolderssettingsprovider") == E_NOTIMPL);
    CHECK(p_unreg(k_provider_name) == S_OK);

    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(region + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *guard = region + GUARD_STRIDE;

    CHECK(p_reg((LPCWSTR)(const void *)guard, cb_one) == E_INVALIDARG);
    CHECK(p_unreg((LPCWSTR)(const void *)guard) == E_INVALIDARG);

    size_t full_bytes = (wcslen(k_provider_name) + 1u) * sizeof(WCHAR);
    size_t prefix_bytes = (wcslen(k_provider_name) - 4u) * sizeof(WCHAR);
    memcpy(guard - prefix_bytes, k_provider_name, prefix_bytes);
    CHECK(p_reg((LPCWSTR)(const void *)(guard - prefix_bytes), cb_one) == E_INVALIDARG);

    memcpy(guard - full_bytes, k_provider_name, full_bytes);
    CHECK(p_reg((LPCWSTR)(const void *)(guard - full_bytes), cb_one) == S_OK);
    CHECK(p_unreg((LPCWSTR)(const void *)(guard - full_bytes)) == S_OK);

    // 2. Live registry delivery, unaligned provider name, replacement, and self-unregister.
    HANDLE tok = NULL;
    CHECK(p_open_tok(GetCurrentProcess(), TOKEN_QUERY, &tok));
    BYTE tok_buf[256];
    DWORD need = 0;
    CHECK(p_get_tok(tok, 1 /* TokenUser */, tok_buf, sizeof(tok_buf), &need));
    CloseHandle(tok);
    PSID user_sid = *(PSID *)(void *)tok_buf;
    DWORD sid_len = g_get_length_sid(user_sid);
    CHECK(sid_len > 0 && sid_len <= sizeof(g_expected_sid));
    memcpy(g_expected_sid, user_sid, sid_len);

    LPWSTR sid_w = NULL;
    CHECK(p_sid_str(user_sid, &sid_w) && sid_w != NULL);
    WCHAR reg_subkey[512];
    CHECK(_snwprintf(reg_subkey, 512, L"%s\\%s", sid_w, k_user_shell_folders) > 0);
    LocalFree(sid_w);

    g_main_tid = GetCurrentThreadId();
    g_cb_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(g_cb_event != NULL);

    BYTE unaligned[128];
    memset(unaligned, 0x5A, sizeof(unaligned));
    memcpy(unaligned + 1u, k_provider_name, full_bytes);
    CHECK(p_reg((LPCWSTR)(const void *)(unaligned + 1u), cb_one) == S_OK);
    CHECK(unaligned[0] == 0x5A && unaligned[1u + full_bytes] == 0x5A);

    HKEY hkey = NULL;
    CHECK(p_reg_create(
        HKEY_USERS, reg_subkey, 0, NULL, 0, KEY_SET_VALUE | KEY_NOTIFY, NULL, &hkey, NULL)
        == ERROR_SUCCESS);

    const WCHAR val_a[] = L"C:\\Temp\\ZeroNotify71A";
    CHECK(p_reg_set(hkey, k_test_val_name, 0, REG_SZ, (const BYTE *)val_a, sizeof(val_a))
        == ERROR_SUCCESS);
    CHECK(WaitForSingleObject(g_cb_event, 5000) == WAIT_OBJECT_0);
    CHECK(g_cb_tag == 1 && g_cb_ok == 1 && g_cb_count == 1);

    // Replace callback with cb_two.
    CHECK(p_reg(k_provider_name, cb_two) == S_OK);
    const WCHAR val_b[] = L"C:\\Temp\\ZeroNotify71B";
    CHECK(p_reg_set(hkey, k_test_val_name, 0, REG_SZ, (const BYTE *)val_b, sizeof(val_b))
        == ERROR_SUCCESS);
    CHECK(WaitForSingleObject(g_cb_event, 5000) == WAIT_OBJECT_0);
    CHECK(g_cb_tag == 2 && g_cb_ok == 1 && g_cb_count == 2);

    // Self-unregister inside callback #2 must not deadlock and must stop future hits.
    InterlockedExchange(&g_self_unreg, 1);
    const WCHAR val_c[] = L"C:\\Temp\\ZeroNotify71C";
    CHECK(p_reg_set(hkey, k_test_val_name, 0, REG_SZ, (const BYTE *)val_c, sizeof(val_c))
        == ERROR_SUCCESS);
    CHECK(WaitForSingleObject(g_cb_event, 5000) == WAIT_OBJECT_0);
    CHECK(g_cb_tag == 2 && g_cb_ok == 1 && g_cb_count == 3);

    CHECK(p_unreg(k_provider_name) == S_OK);
    p_reg_del(hkey, k_test_val_name);
    CHECK(WaitForSingleObject(g_cb_event, 150) == WAIT_TIMEOUT);
    CHECK(g_cb_count == 3);
    p_reg_close(hkey);
    CloseHandle(g_cb_event);

    // 3. SendNotificationsForLibraryItem dynamic guest checks.
    WCHAR tmp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);

    WCHAR base_dir[MAX_PATH], dir_a[MAX_PATH], dir_view[MAX_PATH], dir_nav[MAX_PATH], file_s[MAX_PATH];
    CHECK(_snwprintf(base_dir, MAX_PATH, L"%szero_notify71_%lu", tmp_root, GetCurrentProcessId()) > 0);
    CHECK(_snwprintf(dir_a, MAX_PATH, L"%s\\FolderA", base_dir) > 0);
    CHECK(_snwprintf(dir_view, MAX_PATH, L"%s\\FolderView", base_dir) > 0);
    CHECK(_snwprintf(dir_nav, MAX_PATH, L"%s\\FolderNav", base_dir) > 0);
    CHECK(_snwprintf(file_s, MAX_PATH, L"%s\\stream.txt", base_dir) > 0);

    CreateDirectoryW(base_dir, NULL);
    CHECK(CreateDirectoryW(dir_a, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_view, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_nav, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    HANDLE hf = CreateFileW(file_s, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, "n71", 3, &written, NULL));
    CloseHandle(hf);

    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = notify_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroNotify71Class";
    RegisterClassW(&wc);
    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);

    struct {
        const void *pidl;
        BOOL recursive;
    } entry = {NULL, TRUE};
    ULONG reg_id = p_sh_reg(
        hwnd,
        0x8002, /* SHCNRF_NewDelivery | SHCNRF_ShellLevel */
        SHCNE_CREATE_VAL | SHCNE_MKDIR_VAL | SHCNE_UPDATEDIR_VAL,
        WM_NOTIFY71,
        1,
        &entry);
    CHECK(reg_id != 0);

    // Null & bogus pointers are safe no-ops.
    g_event_count = 0;
    p_send_lib(0, NULL);
    p_send_lib(SLTIF_ITEM_CREATED_VAL, (void *)(uintptr_t)0x10);
    CHECK(g_event_count == 0);

    void *item_dir = NULL, *item_view = NULL, *item_nav = NULL, *item_file = NULL;
    CHECK(p_sh_create(dir_a, NULL, &k_iid_ishell_item, &item_dir) == S_OK);
    CHECK(p_sh_create(dir_view, NULL, &k_iid_ishell_item, &item_view) == S_OK);
    CHECK(p_sh_create(dir_nav, NULL, &k_iid_ishell_item, &item_nav) == S_OK);
    CHECK(p_sh_create(file_s, NULL, &k_iid_ishell_item, &item_file) == S_OK);

    // flags=0 on directory -> 2x SHCNE_UPDATEDIR
    g_event_count = 0;
    p_send_lib(0, item_dir);
    CHECK(g_event_count == 2);
    CHECK(g_events[0].event == SHCNE_UPDATEDIR_VAL && g_events[1].event == SHCNE_UPDATEDIR_VAL);
    CHECK(_wcsicmp(g_events[0].path, dir_a) == 0);

    // flags=2 on directory -> 2x SHCNE_MKDIR
    g_event_count = 0;
    p_send_lib(SLTIF_ITEM_CREATED_VAL, item_dir);
    CHECK(g_event_count == 2);
    CHECK(g_events[0].event == SHCNE_MKDIR_VAL && g_events[1].event == SHCNE_MKDIR_VAL);

    // flags=2 on SFGAO_STREAM guest COM item -> 2x SHCNE_CREATE
    mock_item_t *stream_mock = make_item();
    CHECK(stream_mock != NULL);
    set_ref(&stream_mock->pidl_src, item_file);
    stream_mock->attrs = SFGAO_STREAM_VAL;
    g_event_count = 0;
    p_send_lib(SLTIF_ITEM_CREATED_VAL, stream_mock);
    CHECK(g_event_count == 2);
    CHECK(g_events[0].event == SHCNE_CREATE_VAL && g_events[1].event == SHCNE_CREATE_VAL);
    CHECK(_wcsicmp(g_events[0].path, file_s) == 0);

    // Full COM conversion graph: wrapper (IIdentityName) -> child (IParentAndItem + GetParent)
    // -> parent (View & Nav converters with loc_type=2), verifying child PIDL prepend + 5th stack slot.
    static const BYTE child_seg[6] = {4, 0, 0x31, 0x32, 0, 0};
    LONG view_calls = 0, nav_calls = 0;
    mock_item_t *parent_lib = make_item();
    mock_item_t *child_id = make_item();
    mock_item_t *wrapper = make_item();
    CHECK(parent_lib && child_id && wrapper);
    set_ref(&parent_lib->pidl_src, item_dir);
    set_ref(&parent_lib->view_target, item_view);
    set_ref(&parent_lib->nav_target, item_nav);
    parent_lib->want_pidl = child_seg;
    parent_lib->want_pidl_len = sizeof(child_seg);
    parent_lib->loc_type = 2;
    parent_lib->view_calls = &view_calls;
    parent_lib->nav_calls = &nav_calls;

    set_ref(&child_id->parent_item, parent_lib);
    set_ref(&child_id->pidl_src, item_dir);
    child_id->child_pidl = child_seg;
    child_id->child_pidl_len = sizeof(child_seg);

    set_ref(&wrapper->identity_target, child_id);

    g_event_count = 0;
    p_send_lib(0, wrapper);
    CHECK(view_calls == 1 && nav_calls == 1);
    CHECK(g_event_count == 2);
    CHECK(_wcsicmp(g_events[0].path, dir_view) == 0);
    CHECK(_wcsicmp(g_events[1].path, dir_nav) == 0);

    // loc_type=0 falls back for view, converts for nav; loc_type=1 converts for view, falls back for nav.
    LONG v0 = 0, n0 = 0;
    mock_item_t *loc0 = make_item();
    CHECK(loc0 != NULL);
    set_ref(&loc0->pidl_src, item_dir);
    set_ref(&loc0->view_target, item_view);
    set_ref(&loc0->nav_target, item_nav);
    loc0->loc_type = 0;
    loc0->view_calls = &v0;
    loc0->nav_calls = &n0;
    g_event_count = 0;
    p_send_lib(0, loc0);
    CHECK(v0 == 0 && n0 == 1 && g_event_count == 2);
    CHECK(_wcsicmp(g_events[0].path, dir_a) == 0);
    CHECK(_wcsicmp(g_events[1].path, dir_nav) == 0);

    LONG v1 = 0, n1 = 0;
    mock_item_t *loc1 = make_item();
    CHECK(loc1 != NULL);
    set_ref(&loc1->pidl_src, item_dir);
    set_ref(&loc1->view_target, item_view);
    set_ref(&loc1->nav_target, item_nav);
    loc1->loc_type = 1;
    loc1->view_calls = &v1;
    loc1->nav_calls = &n1;
    g_event_count = 0;
    p_send_lib(0, loc1);
    CHECK(v1 == 1 && n1 == 0 && g_event_count == 2);
    CHECK(_wcsicmp(g_events[0].path, dir_view) == 0);
    CHECK(_wcsicmp(g_events[1].path, dir_a) == 0);

    ULONG other_id = p_sh_reg(hwnd, 0x8002, SHCNE_UPDATEDIR_VAL, WM_NOTIFY71, 1, &entry);
    CHECK(other_id && other_id != reg_id);
    deregister_window(hwnd);
    CHECK(!p_sh_dereg(reg_id) && !p_sh_dereg(other_id));
    g_event_count = 0;
    p_send_lib(0, item_dir);
    CHECK(g_event_count == 0);

    com_release(loc1);
    com_release(loc0);
    com_release(wrapper);
    com_release(child_id);
    com_release(parent_lib);
    com_release(stream_mock);
    com_release(item_file);
    com_release(item_nav);
    com_release(item_view);
    com_release(item_dir);

    CHECK(DestroyWindow(hwnd));
    DeleteFileW(file_s);
    RemoveDirectoryW(dir_nav);
    RemoveDirectoryW(dir_view);
    RemoveDirectoryW(dir_a);
    RemoveDirectoryW(base_dir);

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(sh));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_notify71");
    return 0;
}
