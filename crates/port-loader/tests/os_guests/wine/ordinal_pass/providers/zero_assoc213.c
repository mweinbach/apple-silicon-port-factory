// Dynamic Win64 guest test for windows.storage.dll Wine 12 ordinal-only exports:
//   - #915 SHAssocEnumHandlersForUrl (5-arg Win64 ABI with 1-byte C++ bool in r8b)
//   - #916 SHAssocEnumHandlersForProtocolByApplicationInternal (4-arg Win64 ABI)
//
// Exercises:
//   - Ordinal-only lookup on windows.storage.dll (and negative named-lookup checks)
//   - 1-byte C++ bool ABI in #915 (0x0100 -> false, 0xDEAD000000000001 / 0x02 -> true)
//   - ASSOC_FILTER values: 0 (NONE), 1 (RECOMMENDED), 0x1000 (IsRecentlyInstalled via
//     HKCU\...\ApplicationAssociationToasts DWORD == 0 and NoRecentlyInstalledPrompt)
//   - IID validation: IID_IEnumAssocHandlers and IID_IUnknown accepted, IID_IAssocHandler
//     rejected with E_NOINTERFACE, zero-handler result returns ERROR_NO_ASSOCIATION (0x80070483)
//   - IObjectWithProgID::GetProgID / SetProgID (E_NOTIMPL) / IUnknown identity on handlers
//   - Unaligned riid, ppv, and IEnumAssocHandlers::Next buffers + 0x4000 PAGE_NOACCESS guards
//   - Guest WinRT LauncherQueryInfo via RoRegisterActivationFactories + mid-loop callback
//     revalidation against non-executable vtable tampering
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE              0x4000u
#define HR_NO_ASSOCIATION        ((HRESULT)0x80070483L)
#define HR_E_ACCESSDENIED        ((HRESULT)0x80070005L)
#define ASSOC_FILTER_NONE_VAL    0u
#define ASSOC_FILTER_REC_VAL     1u
#define ASSOC_FILTER_RECENT_VAL  0x1000u
#define ASSOC_TYPE_PROTOCOL_VAL  1u
#define ASSOC_TYPE_URI_VAL       2u

typedef void *HSTRING_VAL;

// Exact 5-arg Win64 ABI for #915: 3rd argument is 1-byte C++ bool in r8b; typed
// as uint64_t here so the guest can explicitly populate upper bits (e.g. 0x100).
typedef HRESULT (WINAPI *pfn_enum_for_url)(
    LPCWSTR pszUrl,
    UINT filter,
    uint64_t fIncludeProtocolRaw,
    const GUID *riid,
    void **ppv);

typedef HRESULT (WINAPI *pfn_enum_for_proto_internal)(
    LPCWSTR pszProtocol,
    UINT filter,
    const GUID *riid,
    void **ppv);

typedef HRESULT (WINAPI *pfn_enum_for_proto_public)(
    LPCWSTR pszProtocol,
    const GUID *riid,
    void **ppv);

typedef void    (WINAPI *pfn_co_task_free)(void *);
typedef HRESULT (WINAPI *pfn_win_create_str)(LPCWSTR, UINT32, HSTRING_VAL *);
typedef HRESULT (WINAPI *pfn_win_delete_str)(HSTRING_VAL);
typedef HRESULT (WINAPI *pfn_ro_register_factories)(
    const HSTRING_VAL *, const void *const *, UINT32, uintptr_t *);
typedef void    (WINAPI *pfn_ro_revoke_factories)(uintptr_t);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_val_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

typedef HRESULT (WINAPI *pfn_com_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_com_addref)(void *);
typedef ULONG   (WINAPI *pfn_com_release)(void *);
typedef HRESULT (WINAPI *pfn_enum_next)(void *, ULONG, void **, ULONG *);
typedef HRESULT (WINAPI *pfn_handler_get_str)(void *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_owp_set_progid)(void *, LPCWSTR);
typedef HRESULT (WINAPI *pfn_owp_get_progid)(void *, LPWSTR *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ienum_assoc_handlers = {
    0x973810AEu, 0x9599u, 0x4B88u, {0x9E, 0x4D, 0x6E, 0xE9, 0x8C, 0x95, 0x52, 0xDA}};
static const GUID k_iid_iassoc_handler = {
    0xF04061ACu, 0x1659u, 0x4A3Fu, {0xA9, 0x54, 0x77, 0x5A, 0xA5, 0x7F, 0xC0, 0x83}};
static const GUID k_iid_iobject_with_progid = {
    0x71E806FBu, 0x8DEEu, 0x46FCu, {0xBF, 0x8C, 0x77, 0x48, 0xA8, 0xA1, 0xAE, 0x13}};
static const GUID k_iid_launcher_query_info = {
    0xDCA3C552u, 0x9D75u, 0x54A4u, {0xB7, 0x8B, 0x5C, 0x7F, 0xBF, 0xD8, 0x50, 0x4B}};

static pfn_co_task_free          g_co_task_free = NULL;
static pfn_win_create_str        g_win_create_str = NULL;
static pfn_win_delete_str        g_win_delete_str = NULL;
static pfn_ro_register_factories g_ro_register = NULL;
static pfn_ro_revoke_factories   g_ro_revoke = NULL;
static pfn_reg_create_w          g_reg_create_w = NULL;
static pfn_reg_open_w            g_reg_open_w = NULL;
static pfn_reg_set_w             g_reg_set_w = NULL;
static pfn_reg_del_val_w         g_reg_del_val_w = NULL;
static pfn_reg_del_tree_w        g_reg_del_tree_w = NULL;
static pfn_reg_close             g_reg_close = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    void **vt = *(void ***)obj;
    return ((pfn_com_qi)vt[0])(obj, iid, out);
}

static ULONG com_release(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_release)vt[2])(obj);
}

// --- Guest WinRT mock for Windows.System.Internal.Launch.LauncherQueryInfo ---

typedef struct {
    const WCHAR *uri_progids[3];
    UINT         uri_count;
    const WCHAR *proto_progids[3];
    UINT         proto_count;
    HRESULT      fail_hr;
    int          tamper_get_at_after_first;
    int          bad_slot11;
} mock_launcher_cfg;

static mock_launcher_cfg g_mock;
static LONG g_live_objs = 0;
static DWORD g_non_exec_data = 0xDEADBEEFu;

typedef struct {
    void       **vtbl;
    LONG         refs;
    UINT         count;
    const WCHAR *items[3];
    void        *tampered_vtbl[8];
} guest_hstr_vec;

static HRESULT WINAPI gvec_qi(guest_hstr_vec *self, const GUID *iid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!iid) return E_POINTER;
    if (guid_eq(iid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gvec_addref(guest_hstr_vec *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gvec_release(guest_hstr_vec *self) {
    LONG r = InterlockedDecrement(&self->refs);
    if (r == 0) {
        InterlockedDecrement(&g_live_objs);
        HeapFree(GetProcessHeap(), 0, self);
    }
    return (ULONG)r;
}

static HRESULT WINAPI gvec_get_size(guest_hstr_vec *self, UINT32 *out) {
    if (!out) return E_POINTER;
    *out = self->count;
    return S_OK;
}

static HRESULT WINAPI gvec_get_at(guest_hstr_vec *self, UINT32 idx, HSTRING_VAL *out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (idx >= self->count) return E_INVALIDARG;
    const WCHAR *s = self->items[idx];
    HRESULT hr = g_win_create_str(s, (UINT32)wcslen(s), out);
    if (hr < 0) return hr;
    if (g_mock.tamper_get_at_after_first && idx == 0) {
        for (int i = 0; i < 8; i++) self->tampered_vtbl[i] = self->vtbl[i];
        self->tampered_vtbl[6] = (void *)&g_non_exec_data;
        self->vtbl = self->tampered_vtbl;
    }
    return S_OK;
}

static void *g_vec_vtbl[8] = {
    (void *)(uintptr_t)gvec_qi,
    (void *)(uintptr_t)gvec_addref,
    (void *)(uintptr_t)gvec_release,
    NULL,
    NULL,
    NULL,
    (void *)(uintptr_t)gvec_get_at,
    (void *)(uintptr_t)gvec_get_size,
};

typedef struct {
    void **vtbl;
    LONG   refs;
} guest_launcher_statics;

static HRESULT WINAPI gstat_qi(guest_launcher_statics *self, const GUID *iid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!iid) return E_POINTER;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_launcher_query_info)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gstat_addref(guest_launcher_statics *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gstat_release(guest_launcher_statics *self) {
    LONG r = InterlockedDecrement(&self->refs);
    if (r == 0) {
        InterlockedDecrement(&g_live_objs);
        HeapFree(GetProcessHeap(), 0, self);
    }
    return (ULONG)r;
}

static HRESULT WINAPI gstat_find_progids(
    guest_launcher_statics *self,
    UINT32 assoc_type,
    HSTRING_VAL subject,
    void **out_vec
) {
    (void)self;
    (void)subject;
    if (!out_vec) return E_POINTER;
    *out_vec = NULL;
    if (g_mock.fail_hr < 0) return g_mock.fail_hr;

    guest_hstr_vec *v = (guest_hstr_vec *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*v));
    if (!v) return E_OUTOFMEMORY;
    v->vtbl = g_vec_vtbl;
    v->refs = 1;
    if (assoc_type == ASSOC_TYPE_URI_VAL) {
        v->count = g_mock.uri_count;
        for (UINT i = 0; i < v->count; i++) v->items[i] = g_mock.uri_progids[i];
    } else if (assoc_type == ASSOC_TYPE_PROTOCOL_VAL) {
        v->count = g_mock.proto_count;
        for (UINT i = 0; i < v->count; i++) v->items[i] = g_mock.proto_progids[i];
    }
    InterlockedIncrement(&g_live_objs);
    *out_vec = v;
    return S_OK;
}

static void *g_statics_vtbl_good[12] = {
    (void *)(uintptr_t)gstat_qi,
    (void *)(uintptr_t)gstat_addref,
    (void *)(uintptr_t)gstat_release,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
    (void *)(uintptr_t)gstat_find_progids,
};

static void *g_statics_vtbl_bad[12] = {
    (void *)(uintptr_t)gstat_qi,
    (void *)(uintptr_t)gstat_addref,
    (void *)(uintptr_t)gstat_release,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
    (void *)&g_non_exec_data,
};

static HRESULT WINAPI guest_get_activation_factory(HSTRING_VAL class_id, void **out_factory) {
    (void)class_id;
    if (!out_factory) return E_POINTER;
    *out_factory = NULL;
    guest_launcher_statics *s =
        (guest_launcher_statics *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*s));
    if (!s) return E_OUTOFMEMORY;
    s->vtbl = g_mock.bad_slot11 ? g_statics_vtbl_bad : g_statics_vtbl_good;
    s->refs = 1;
    InterlockedIncrement(&g_live_objs);
    *out_factory = s;
    return S_OK;
}

// --- Registry and file helpers ---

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

static void reg_del_val(HKEY root, LPCWSTR subkey, LPCWSTR name) {
    HKEY key = NULL;
    if (g_reg_open_w(root, subkey, 0, KEY_SET_VALUE, &key) == 0) {
        g_reg_del_val_w(key, name);
        g_reg_close(key);
    }
}

static int make_temp_exe(WCHAR *path_out, LPCWSTR leaf) {
    DWORD n = GetTempPathW(MAX_PATH, path_out);
    if (!n || n + wcslen(leaf) + 1 >= MAX_PATH) return 0;
    wcscpy(path_out + n, leaf);
    HANDLE h = CreateFileW(path_out, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, "MZfixture", 9, &written, NULL) && written == 9;
    CloseHandle(h);
    return ok ? 1 : 0;
}

static void make_cmd(WCHAR *cmd_out, size_t cap, LPCWSTR exe_path) {
    size_t len = wcslen(exe_path);
    if (len + 8u >= cap) {
        cmd_out[0] = 0;
        return;
    }
    cmd_out[0] = L'"';
    memcpy(cmd_out + 1, exe_path, len * sizeof(WCHAR));
    wcscpy(cmd_out + 1 + len, L"\" \"%1\"");
}

static int drain_enum_names(void *enumerator, WCHAR names[][MAX_PATH], int max_names, int *out_count) {
    *out_count = 0;
    void **vt = *(void ***)enumerator;
    pfn_enum_next next_fn = (pfn_enum_next)vt[3];
    for (;;) {
        BYTE packed_item[10];
        BYTE packed_cnt[6];
        memset(packed_item, 0x6A, sizeof(packed_item));
        memset(packed_cnt, 0xD3, sizeof(packed_cnt));
        HRESULT hr = next_fn(
            enumerator,
            1,
            (void **)(packed_item + 1),
            (ULONG *)(packed_cnt + 1));
        if (packed_item[0] != 0x6A || packed_item[9] != 0x6A) return 0;
        if (packed_cnt[0] != 0xD3 || packed_cnt[5] != 0xD3) return 0;
        ULONG fetched = 0;
        memcpy(&fetched, packed_cnt + 1, sizeof(fetched));
        if (fetched == 0) {
            if (hr != S_FALSE) return 0;
            break;
        }
        if (hr != S_OK || fetched != 1) return 0;
        void *item = NULL;
        memcpy(&item, packed_item + 1, sizeof(item));
        if (!item) return 0;
        void **ivt = *(void ***)item;
        LPWSTR exe = NULL;
        if (((pfn_handler_get_str)ivt[3])(item, &exe) != S_OK || !exe) {
            com_release(item);
            return 0;
        }
        if (*out_count < max_names) {
            wcsncpy(names[*out_count], exe, MAX_PATH - 1);
            names[*out_count][MAX_PATH - 1] = 0;
        }
        (*out_count)++;
        g_co_task_free(exe);
        /* The public enumerator creates items on demand. The internal one
         * owns the collected items until its final release. */
        com_release(item);
    }
    return 1;
}

static int list_contains_ci(WCHAR names[][MAX_PATH], int count, LPCWSTR target) {
    for (int i = 0; i < count; i++) {
        if (_wcsicmp(names[i], target) == 0) return 1;
    }
    return 0;
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ws && ole && combase && adv);

    pfn_enum_for_url p915 = (pfn_enum_for_url)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(915));
    pfn_enum_for_proto_internal p916 =
        (pfn_enum_for_proto_internal)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(916));
    pfn_enum_for_proto_public pProtoPub =
        (pfn_enum_for_proto_public)(void *)GetProcAddress(ws, "SHAssocEnumHandlersForProtocolByApplication");
    CHECK(p915 != NULL);
    CHECK(p916 != NULL);
    CHECK(pProtoPub != NULL);
    CHECK((void *)p915 != (void *)p916);
    // Ordinal-only in Wine 12 / retail windows.storage.dll: must not resolve by name.
    CHECK(GetProcAddress(ws, "SHAssocEnumHandlersForUrl") == NULL);
    CHECK(GetProcAddress(ws, "SHAssocEnumHandlersForProtocolByApplicationInternal") == NULL);

    g_co_task_free = (pfn_co_task_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    g_win_create_str = (pfn_win_create_str)(void *)GetProcAddress(combase, "WindowsCreateString");
    g_win_delete_str = (pfn_win_delete_str)(void *)GetProcAddress(combase, "WindowsDeleteString");
    g_ro_register = (pfn_ro_register_factories)(void *)GetProcAddress(combase, "RoRegisterActivationFactories");
    g_ro_revoke = (pfn_ro_revoke_factories)(void *)GetProcAddress(combase, "RoRevokeActivationFactories");
    g_reg_create_w = (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    g_reg_open_w = (pfn_reg_open_w)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    g_reg_set_w = (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    g_reg_del_val_w = (pfn_reg_del_val_w)(void *)GetProcAddress(adv, "RegDeleteValueW");
    g_reg_del_tree_w = (pfn_reg_del_tree_w)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    g_reg_close = (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(g_co_task_free && g_win_create_str && g_win_delete_str && g_ro_register && g_ro_revoke);
    CHECK(g_reg_create_w && g_reg_open_w && g_reg_set_w && g_reg_del_val_w && g_reg_del_tree_w && g_reg_close);

    // Guard-page allocation (0x4000 RW followed by 0x4000 PAGE_NOACCESS).
    BYTE *guard_buf = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_buf != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_buf + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *noaccess = guard_buf + PAGE_STRIDE;

    static const WCHAR k_proto[]     = L"port-assoc213-guest";
    static const WCHAR k_url[]       = L"port-assoc213-guest://host.test/item?x=1";
    static const WCHAR k_prog_a[]    = L"Port.Assoc213Guest.AppA";
    static const WCHAR k_prog_b[]    = L"Port.Assoc213Guest.AppB";
    static const WCHAR k_prog_uri[]  = L"Port.Assoc213Guest.UriApp";
    static const WCHAR k_cap_a[]     = L"Software\\PortAssoc213GuestA\\Capabilities";
    static const WCHAR k_cap_b[]     = L"Software\\PortAssoc213GuestB\\Capabilities";
    static const WCHAR k_reg_apps[]  = L"Software\\RegisteredApplications";
    static const WCHAR k_toasts[]    = L"Software\\Microsoft\\Windows\\CurrentVersion\\ApplicationAssociationToasts";
    static const WCHAR k_toast_a[]   = L"Port.Assoc213Guest.AppA_port-assoc213-guest";
    static const WCHAR k_toast_b[]   = L"Port.Assoc213Guest.AppB_port-assoc213-guest";
    static const WCHAR k_toast_uri[] = L"Port.Assoc213Guest.UriApp_port-assoc213-guest://host.test/item?x=1";

    WCHAR exe_a[MAX_PATH] = {0}, exe_b[MAX_PATH] = {0}, exe_uri[MAX_PATH] = {0};
    WCHAR cmd_a[MAX_PATH + 32] = {0}, cmd_b[MAX_PATH + 32] = {0}, cmd_uri[MAX_PATH + 32] = {0};
    CHECK(make_temp_exe(exe_a, L"port_assoc213_a.exe"));
    CHECK(make_temp_exe(exe_b, L"port_assoc213_b.exe"));
    CHECK(make_temp_exe(exe_uri, L"port_assoc213_uri.exe"));
    make_cmd(cmd_a, sizeof(cmd_a) / sizeof(cmd_a[0]), exe_a);
    make_cmd(cmd_b, sizeof(cmd_b) / sizeof(cmd_b[0]), exe_b);
    make_cmd(cmd_uri, sizeof(cmd_uri) / sizeof(cmd_uri[0]), exe_uri);

    int rc = 1;
    uintptr_t ro_cookie = 0;

    if (!reg_set_sz(HKEY_CLASSES_ROOT, L"Port.Assoc213Guest.AppA\\shell\\open\\command", L"", cmd_a) ||
        !reg_set_sz(HKEY_CLASSES_ROOT, L"Port.Assoc213Guest.AppA\\Application", L"ApplicationName", L"Guest App A") ||
        !reg_set_sz(HKEY_CLASSES_ROOT, L"Port.Assoc213Guest.AppB\\shell\\open\\command", L"", cmd_b) ||
        !reg_set_sz(HKEY_CLASSES_ROOT, L"Port.Assoc213Guest.AppB\\Application", L"ApplicationName", L"Guest App B") ||
        !reg_set_sz(HKEY_CLASSES_ROOT, L"Port.Assoc213Guest.UriApp\\shell\\open\\command", L"", cmd_uri) ||
        !reg_set_sz(HKEY_CLASSES_ROOT, L"Port.Assoc213Guest.UriApp\\Application", L"ApplicationName", L"Guest URI App") ||
        !reg_set_sz(HKEY_CURRENT_USER, L"Software\\PortAssoc213GuestA\\Capabilities\\URLAssociations", k_proto, k_prog_a) ||
        !reg_set_sz(HKEY_CURRENT_USER, L"Software\\PortAssoc213GuestB\\Capabilities\\URLAssociations", k_proto, k_prog_b) ||
        !reg_set_sz(HKEY_CURRENT_USER, k_reg_apps, L"PortAssoc213GuestA", k_cap_a) ||
        !reg_set_sz(HKEY_CURRENT_USER, k_reg_apps, L"PortAssoc213GuestB", k_cap_b)) {
        goto cleanup;
    }

    // -----------------------------------------------------------------------
    // 1. #916 guard-page, invalid-argument, empty, IID, unaligned, and filter checks
    // -----------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0x1234;
        if (p916(k_proto, 0, &k_iid_ienum_assoc_handlers, NULL) != E_POINTER) goto cleanup;
        if (p916(k_proto, 0, &k_iid_ienum_assoc_handlers, (void **)noaccess) != E_POINTER) goto cleanup;
        if (p916(k_proto, 0, NULL, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p916(k_proto, 0, (const GUID *)noaccess, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p916((LPCWSTR)noaccess, 0, &k_iid_ienum_assoc_handlers, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p916(NULL, 0, &k_iid_ienum_assoc_handlers, &out) != E_INVALIDARG || out != NULL) goto cleanup;
        if (p916(L"bad:scheme", 0, &k_iid_ienum_assoc_handlers, &out) != E_INVALIDARG || out != NULL) goto cleanup;

        out = (void *)(uintptr_t)0x1234;
        if (p916(L"port-assoc213-missing", 0, &k_iid_ienum_assoc_handlers, &out) != HR_NO_ASSOCIATION ||
            out != NULL) {
            goto cleanup;
        }

        out = (void *)(uintptr_t)0x1234;
        if (p916(k_proto, 0, &k_iid_iassoc_handler, &out) != E_NOINTERFACE || out != NULL) goto cleanup;

        // Cross-check parity with public SHAssocEnumHandlersForProtocolByApplication.
        if (pProtoPub(k_proto, &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) goto cleanup;
        {
            WCHAR pub_names[4][MAX_PATH];
            int pub_count = 0;
            if (!drain_enum_names(out, pub_names, 4, &pub_count) || pub_count != 2 ||
                !list_contains_ci(pub_names, pub_count, exe_a) ||
                !list_contains_ci(pub_names, pub_count, exe_b)) {
                com_release(out);
                goto cleanup;
            }
            if (com_release(out) != 0) goto cleanup;
        }

        // Unaligned riid + unaligned ppv for filter=0 and filter=1.
        UINT filters[2] = {ASSOC_FILTER_NONE_VAL, ASSOC_FILTER_REC_VAL};
        for (int fi = 0; fi < 2; fi++) {
            BYTE packed_iid[18];
            BYTE packed_out[10];
            memset(packed_iid, 0xCC, sizeof(packed_iid));
            memset(packed_out, 0x33, sizeof(packed_out));
            memcpy(packed_iid + 1, &k_iid_ienum_assoc_handlers, sizeof(GUID));
            if (p916(k_proto, filters[fi], (const GUID *)(packed_iid + 1), (void **)(packed_out + 1)) != S_OK) {
                goto cleanup;
            }
            if (packed_out[0] != 0x33 || packed_out[9] != 0x33) goto cleanup;
            void *en = NULL;
            memcpy(&en, packed_out + 1, sizeof(en));
            if (!en) goto cleanup;
            WCHAR names[4][MAX_PATH];
            int count = 0;
            if (!drain_enum_names(en, names, 4, &count) || count != 2) {
                com_release(en);
                goto cleanup;
            }
            if (!list_contains_ci(names, count, exe_a) || !list_contains_ci(names, count, exe_b)) {
                com_release(en);
                goto cleanup;
            }
            if (com_release(en) != 0) goto cleanup;
        }

        // IID_IUnknown accepted + IObjectWithProgID on returned IAssocHandler.
        if (p916(k_proto, 0, &k_iid_iunknown, &out) != S_OK || !out) goto cleanup;
        void *en_qi = NULL;
        if (com_qi(out, &k_iid_ienum_assoc_handlers, &en_qi) != S_OK || en_qi != out) {
            com_release(out);
            goto cleanup;
        }
        com_release(en_qi);

        void *item = NULL;
        void **evt = *(void ***)out;
        if (((pfn_enum_next)evt[3])(out, 1, &item, NULL) != S_OK || !item) {
            com_release(out);
            goto cleanup;
        }
        void *owp = NULL;
        if (com_qi(item, &k_iid_iobject_with_progid, &owp) != S_OK || !owp) {
            com_release(item);
            com_release(out);
            goto cleanup;
        }
        void **ovt = *(void ***)owp;
        if (((pfn_owp_set_progid)ovt[3])(owp, L"Ignored") != E_NOTIMPL) {
            com_release(owp);
            com_release(item);
            com_release(out);
            goto cleanup;
        }
        LPWSTR pid = NULL;
        if (((pfn_owp_get_progid)ovt[4])(owp, &pid) != S_OK || !pid) {
            com_release(owp);
            com_release(item);
            com_release(out);
            goto cleanup;
        }
        int pid_ok = (_wcsicmp(pid, k_prog_a) == 0 || _wcsicmp(pid, k_prog_b) == 0);
        g_co_task_free(pid);
        void *u1 = NULL, *u2 = NULL;
        int id_ok = (com_qi(item, &k_iid_iunknown, &u1) == S_OK &&
                     com_qi(owp, &k_iid_iunknown, &u2) == S_OK && u1 == u2);
        if (u1) com_release(u1);
        if (u2) com_release(u2);
        com_release(owp);
        com_release(item);
        com_release(out);
        if (!pid_ok || !id_ok) goto cleanup;

        // filter = 0x1000 (IsRecentlyInstalled): toast AppA (0), leave AppB nonzero (1).
        if (!reg_set_dword(HKEY_CURRENT_USER, k_toasts, k_toast_a, 0) ||
            !reg_set_dword(HKEY_CURRENT_USER, k_toasts, k_toast_b, 1)) {
            goto cleanup;
        }
        if (p916(k_proto, ASSOC_FILTER_RECENT_VAL, &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) {
            goto cleanup;
        }
        WCHAR names[4][MAX_PATH];
        int count = 0;
        if (!drain_enum_names(out, names, 4, &count) || count != 1 || _wcsicmp(names[0], exe_b) != 0) {
            com_release(out);
            goto cleanup;
        }
        if (com_release(out) != 0) goto cleanup;

        // Suppress AppB via NoRecentlyInstalledPrompt -> 0x1000 yields ERROR_NO_ASSOCIATION.
        if (!reg_set_sz(HKEY_CLASSES_ROOT, k_prog_b, L"NoRecentlyInstalledPrompt", L"")) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p916(k_proto, ASSOC_FILTER_RECENT_VAL, &k_iid_ienum_assoc_handlers, &out) != HR_NO_ASSOCIATION ||
            out != NULL) {
            goto cleanup;
        }
        // Unfiltered (0) still returns both.
        if (p916(k_proto, 0, &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) goto cleanup;
        if (!drain_enum_names(out, names, 4, &count) || count != 2) {
            com_release(out);
            goto cleanup;
        }
        if (com_release(out) != 0) goto cleanup;

        // Clean up toast / suppression state for subsequent tests.
        reg_del_val(HKEY_CLASSES_ROOT, k_prog_b, L"NoRecentlyInstalledPrompt");
        reg_del_val(HKEY_CURRENT_USER, k_toasts, k_toast_a);
        reg_del_val(HKEY_CURRENT_USER, k_toasts, k_toast_b);
    }

    // -----------------------------------------------------------------------
    // 2. #915 5-arg ABI, 1-byte C++ bool (r8b), guard pages, scheme limits, IID
    // -----------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 1u, &k_iid_ienum_assoc_handlers, NULL) != E_POINTER) goto cleanup;
        if (p915(k_url, 0, 1u, &k_iid_ienum_assoc_handlers, (void **)noaccess) != E_POINTER) goto cleanup;
        if (p915(k_url, 0, 1u, (const GUID *)noaccess, &out) != E_POINTER || out != NULL) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p915((LPCWSTR)noaccess, 0, 1u, &k_iid_ienum_assoc_handlers, &out) != E_POINTER || out != NULL) {
            goto cleanup;
        }
        out = (void *)(uintptr_t)0x1234;
        if (p915(NULL, 0, 1u, &k_iid_ienum_assoc_handlers, &out) != E_INVALIDARG || out != NULL) goto cleanup;

        // 1-byte bool FALSE: both 0x0 and 0x0100 (r8b == 0, upper bits nonzero) must skip protocol fallback!
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 0x0000000000000000ULL, &k_iid_ienum_assoc_handlers, &out) != HR_NO_ASSOCIATION ||
            out != NULL) {
            goto cleanup;
        }
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 0x0000000000000100ULL, &k_iid_ienum_assoc_handlers, &out) != HR_NO_ASSOCIATION ||
            out != NULL) {
            goto cleanup;
        }

        // 1-byte bool TRUE: 0xDEAD000000000001 and 0x02 both enable protocol fallback.
        uint64_t true_vals[2] = {0xDEAD000000000001ULL, 0x0000000000000002ULL};
        for (int ti = 0; ti < 2; ti++) {
            if (p915(k_url, 0, true_vals[ti], &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) {
                goto cleanup;
            }
            WCHAR names[4][MAX_PATH];
            int count = 0;
            if (!drain_enum_names(out, names, 4, &count) || count != 2 ||
                !list_contains_ci(names, count, exe_a) || !list_contains_ci(names, count, exe_b)) {
                com_release(out);
                goto cleanup;
            }
            if (com_release(out) != 0) goto cleanup;
        }

        // Wrong IID with valid URL + protocol handlers -> E_NOINTERFACE.
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 1u, &k_iid_iassoc_handler, &out) != E_NOINTERFACE || out != NULL) goto cleanup;

        // Scheme-less URL and 32-char scheme (>= 0x20 buffer) -> ERROR_NO_ASSOCIATION.
        if (p915(L"not-a-url", 0, 1u, &k_iid_ienum_assoc_handlers, &out) != HR_NO_ASSOCIATION) goto cleanup;
        if (p915(L"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa://host", 0, 1u, &k_iid_ienum_assoc_handlers, &out) !=
            HR_NO_ASSOCIATION) {
            goto cleanup;
        }
    }

    // -----------------------------------------------------------------------
    // 3. Guest WinRT LauncherQueryInfo + callback revalidation
    // -----------------------------------------------------------------------
    {
        static const WCHAR k_lqi_class[] = L"Windows.System.Internal.Launch.LauncherQueryInfo";
        HSTRING_VAL h_cls = NULL;
        if (g_win_create_str(k_lqi_class, (UINT32)wcslen(k_lqi_class), &h_cls) != S_OK) goto cleanup;
        const void *cb_ptr = (const void *)(uintptr_t)guest_get_activation_factory;
        HRESULT reg_hr = g_ro_register(&h_cls, &cb_ptr, 1u, &ro_cookie);
        g_win_delete_str(h_cls);
        if (reg_hr != S_OK || ro_cookie == 0) goto cleanup;

        // Scenario A: URI-specific AppUriHandler returned even when bool == false (0x100),
        // and prepended ahead of protocol handlers when bool == true (1).
        memset(&g_mock, 0, sizeof(g_mock));
        g_mock.uri_progids[0] = k_prog_uri;
        g_mock.uri_count = 1;

        void *out = NULL;
        if (p915(k_url, 0, 0x0000000000000100ULL, &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) {
            goto cleanup;
        }
        WCHAR names[4][MAX_PATH];
        int count = 0;
        if (!drain_enum_names(out, names, 4, &count) || count != 1 || _wcsicmp(names[0], exe_uri) != 0) {
            com_release(out);
            goto cleanup;
        }
        if (com_release(out) != 0) goto cleanup;

        if (p915(k_url, 0, 1u, &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) goto cleanup;
        if (!drain_enum_names(out, names, 4, &count) || count != 3 ||
            _wcsicmp(names[0], exe_uri) != 0 ||
            !list_contains_ci(names, count, exe_a) ||
            !list_contains_ci(names, count, exe_b)) {
            com_release(out);
            goto cleanup;
        }
        if (com_release(out) != 0) goto cleanup;

        // Toast the URL-specific handler and filter with 0x1000 while bool == false -> ERROR_NO_ASSOCIATION.
        if (!reg_set_dword(HKEY_CURRENT_USER, k_toasts, k_toast_uri, 0)) goto cleanup;
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, ASSOC_FILTER_RECENT_VAL, 0u, &k_iid_ienum_assoc_handlers, &out) != HR_NO_ASSOCIATION ||
            out != NULL) {
            goto cleanup;
        }
        reg_del_val(HKEY_CURRENT_USER, k_toasts, k_toast_uri);

        // Scenario B: FindProgIds failure propagates in #915, ignored by #916 (registry still works).
        memset(&g_mock, 0, sizeof(g_mock));
        g_mock.fail_hr = HR_E_ACCESSDENIED;
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 1u, &k_iid_ienum_assoc_handlers, &out) != HR_E_ACCESSDENIED || out != NULL) {
            goto cleanup;
        }
        if (p916(k_proto, 0, &k_iid_ienum_assoc_handlers, &out) != S_OK || !out) goto cleanup;
        if (!drain_enum_names(out, names, 4, &count) || count != 2) {
            com_release(out);
            goto cleanup;
        }
        if (com_release(out) != 0) goto cleanup;

        // Scenario C: Mid-loop vtable tampering on IVectorView::GetAt caught by callback revalidation.
        memset(&g_mock, 0, sizeof(g_mock));
        g_mock.uri_progids[0] = k_prog_uri;
        g_mock.uri_progids[1] = k_prog_a;
        g_mock.uri_count = 2;
        g_mock.tamper_get_at_after_first = 1;
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 0u, &k_iid_ienum_assoc_handlers, &out) != E_POINTER || out != NULL) {
            goto cleanup;
        }

        // Scenario D: Non-executable FindProgIds slot 11 rejected before dispatch.
        memset(&g_mock, 0, sizeof(g_mock));
        g_mock.bad_slot11 = 1;
        out = (void *)(uintptr_t)0x1234;
        if (p915(k_url, 0, 0u, &k_iid_ienum_assoc_handlers, &out) != E_POINTER || out != NULL) {
            goto cleanup;
        }

        g_ro_revoke(ro_cookie);
        ro_cookie = 0;
        if (g_live_objs != 0) goto cleanup;
    }

    rc = 0;

cleanup:
    if (ro_cookie != 0) g_ro_revoke(ro_cookie);
    reg_del_val(HKEY_CLASSES_ROOT, k_prog_b, L"NoRecentlyInstalledPrompt");
    reg_del_val(HKEY_CURRENT_USER, k_toasts, k_toast_a);
    reg_del_val(HKEY_CURRENT_USER, k_toasts, k_toast_b);
    reg_del_val(HKEY_CURRENT_USER, k_toasts, k_toast_uri);
    reg_del_val(HKEY_CURRENT_USER, k_reg_apps, L"PortAssoc213GuestA");
    reg_del_val(HKEY_CURRENT_USER, k_reg_apps, L"PortAssoc213GuestB");
    g_reg_del_tree_w(HKEY_CURRENT_USER, L"Software\\PortAssoc213GuestA");
    g_reg_del_tree_w(HKEY_CURRENT_USER, L"Software\\PortAssoc213GuestB");
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_prog_a);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_prog_b);
    g_reg_del_tree_w(HKEY_CLASSES_ROOT, k_prog_uri);
    DeleteFileW(exe_a);
    DeleteFileW(exe_b);
    DeleteFileW(exe_uri);
    VirtualFree(guard_buf, 0, MEM_RELEASE);
    if (rc != 0) {
        fprintf(stderr, "FAIL: zero_assoc213 failed (g_live_objs=%ld)\n", (long)g_live_objs);
        return 1;
    }
    puts("PASS zero_assoc213");
    return 0;
}
