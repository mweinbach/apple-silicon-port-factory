// Dynamic Win64 guest checks for windows.storage.dll verified guest-local exports:
//   1. CheckSmartScreenWithAltFile (named-only; Win11 #146, RVA 0x1b75c0)
//   2. PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage
//      (named + Wine ordinal #9; Win11 #54, RVA 0x29250)
//   3. QueryStorageAccess_FullTrustCaller_ForToken
//      (named-only; Win11 #371, RVA 0x338990)
//
// Verified against retail AMD64 windows.storage.dll 10.0.26100.863 + matched PDB
// {3D78230D-F041-182A-BEE0-3363FBB75385} and retail shell32.dll callsite 0x3f2cba.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define A469_S_OK                   ((HRESULT)0x00000000L)
#define A469_E_NOINTERFACE          ((HRESULT)0x80004002L)
#define A469_E_POINTER              ((HRESULT)0x80004003L)
#define A469_E_FAIL                 ((HRESULT)0x80004005L)
#define A469_E_UNEXPECTED           ((HRESULT)0x8000FFFFL)
#define A469_E_INVALIDARG           ((HRESULT)0x80070057L)
#define A469_E_ACCESSDENIED         ((HRESULT)0x80070005L)
#define A469_HR_INVALID_HANDLE      ((HRESULT)0x80070006L)
#define A469_HR_CANCELLED           ((HRESULT)0x800704C7L)
#define A469_HR_BAD_IMP_LEVEL       ((HRESULT)0x80070542L)
#define A469_HR_NO_ASSOC            ((HRESULT)0x80070483L)
#define A469_HR_ZONE_BLOCKED        ((HRESULT)0xFFFFFFFEL)

#define A469_SFGAO_STREAM           0x00400000u
#define A469_SFGAO_FOLDER           0x20000000u
#define A469_SFGAO_FILESYSTEM       0x40000000u
#define A469_AQ_DIRECT              0x010F0000u
#define A469_KF_FLAG_CREATE         0x00008000u
#define A469_VOLUME_NAME_NT         0x00000002u

#define A469_URLPOLICY_ALLOW        0u
#define A469_URLPOLICY_QUERY        1u
#define A469_URLPOLICY_DISALLOW     3u

#define A469_ORIGIN_CLAIM_ATTR      0x00020011ULL
#define A469_ORIGIN_CLAIM_SIZE      0x20Cu

#define A469_IL_LOW_RID             0x00001000u
#define A469_IL_MEDIUM_RID          0x00002000u
#define A469_TOKEN_INTEGRITY_LEVEL  25u

typedef HRESULT (WINAPI *FnCheckSmartScreenWithAltFile)(
    void *psi, LPCWSTR alt_file, LPCWSTR source, void *site, void *pae, BOOL force_prompt);
typedef HRESULT (WINAPI *FnPathContainedKnownFolder)(
    LPCWSTR nt_path, HANDLE token, BOOL *contained, BOOL *out2);
typedef HRESULT (WINAPI *FnQueryStorageAccessForToken)(
    HANDLE token, LPCWSTR path, BOOL *has_access);
typedef HRESULT (WINAPI *FnSHCreateItemFromParsingName)(
    LPCWSTR path, void *pbc, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *FnSHGetKnownFolderPath)(
    const GUID *rfid, DWORD flags, HANDLE token, LPWSTR *out_path);
typedef LPVOID (WINAPI *FnCoTaskMemAlloc)(SIZE_T cb);
typedef void (WINAPI *FnCoTaskMemFree)(LPVOID pv);
typedef BOOL (WINAPI *FnCreateRestrictedToken)(
    HANDLE existing, DWORD flags,
    DWORD disable_count, const SID_AND_ATTRIBUTES *sids_to_disable,
    DWORD delete_count, const LUID_AND_ATTRIBUTES *privs_to_delete,
    DWORD restrict_count, const SID_AND_ATTRIBUTES *sids_to_restrict,
    HANDLE *new_token);

static FnCoTaskMemAlloc g_co_alloc = NULL;
static FnCoTaskMemFree g_co_free = NULL;
static FnCheckSmartScreenWithAltFile g_smart_fn = NULL;

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    {0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u}
};
static const GUID kIID_IShellItem = {
    0x43826D1Eu, 0xE718u, 0x42EEu,
    {0xBCu, 0x55u, 0xA1u, 0xE2u, 0x61u, 0xC3u, 0x7Bu, 0xFEu}
};
static const GUID kIID_IServiceProvider = {
    0x6D5140C1u, 0x7436u, 0x11CEu,
    {0x80u, 0x34u, 0x00u, 0xAAu, 0x00u, 0x60u, 0x09u, 0xFAu}
};
static const GUID kIID_IObjectWithSite = {
    0xFC4801A3u, 0x2BA9u, 0x11CFu,
    {0xA2u, 0x29u, 0x00u, 0xAAu, 0x00u, 0x3Du, 0x73u, 0x52u}
};
static const GUID kIID_IOleWindow = {
    0x00000114u, 0x0000u, 0x0000u,
    {0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u}
};
static const GUID kIID_ProcessCreationProps = {
    0xA8CFDC36u, 0x0812u, 0x41E8u,
    {0x82u, 0x2Au, 0x0Bu, 0x69u, 0xE4u, 0x30u, 0xA4u, 0x12u}
};
static const GUID kSID_ExecuteNoZoneChecks = {
    0xD9FD6033u, 0x72F7u, 0x4763u,
    {0xBCu, 0x7Du, 0xC0u, 0x37u, 0x13u, 0xD7u, 0xD1u, 0xC5u}
};
static const GUID kFOLDERID_Screenshots = {
    0xB7BEDE81u, 0xDF94u, 0x4682u,
    {0xA7u, 0xD8u, 0x57u, 0xA5u, 0x26u, 0x20u, 0xB8u, 0x6Fu}
};
static const GUID kFOLDERID_RoamingAppData = {
    0x3EB685DBu, 0x65F9u, 0x4CF6u,
    {0xA0u, 0x3Au, 0xE3u, 0xEFu, 0x65u, 0x72u, 0x9Fu, 0x3Du}
};

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

// ---- Guest IUnknown / IShellItem ----
typedef struct GuestShellItem GuestShellItem;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestShellItem *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestShellItem *);
    ULONG   (WINAPI *Release)(GuestShellItem *);
    HRESULT (WINAPI *BindToHandler)(GuestShellItem *);
    HRESULT (WINAPI *GetParent)(GuestShellItem *);
    HRESULT (WINAPI *GetDisplayName)(GuestShellItem *, DWORD, LPWSTR *);
    HRESULT (WINAPI *GetAttributes)(GuestShellItem *, DWORD, DWORD *);
    HRESULT (WINAPI *Compare)(GuestShellItem *);
} GuestShellItemVtbl;

struct GuestShellItem {
    const GuestShellItemVtbl *lpVtbl;
    DWORD attrs;
    HRESULT attrs_hr;
    HRESULT name_hr;
    const WCHAR *path;
    DWORD get_name_calls;
    int return_null_name;
    int swap_vtbl_on_attrs;
    void *free_ptr_on_get_name;
    SIZE_T aba_realloc_size;
};

static const GuestShellItemVtbl g_gsi_alt_vtbl;

static HRESULT WINAPI gsi_qi(GuestShellItem *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return A469_E_NOINTERFACE;
}
static ULONG WINAPI gsi_ref(GuestShellItem *self) { (void)self; return 1u; }
static HRESULT WINAPI gsi_stub(GuestShellItem *self) { (void)self; return A469_E_FAIL; }
static HRESULT WINAPI gsi_get_display_name(GuestShellItem *self, DWORD sigdn, LPWSTR *out) {
    (void)sigdn;
    self->get_name_calls++;
    if (self->free_ptr_on_get_name != NULL) {
        HANDLE heap = GetProcessHeap();
        void *p = self->free_ptr_on_get_name;
        self->free_ptr_on_get_name = NULL;
        HeapFree(heap, 0u, p);
        if (self->aba_realloc_size != 0u) {
            void *aba = HeapAlloc(heap, 0u, self->aba_realloc_size);
            if (aba != NULL) {
                memset(aba, 0xCC, self->aba_realloc_size);
            }
        }
    }
    if (self->name_hr < 0) return self->name_hr;
    if (self->return_null_name) {
        *out = NULL;
        return A469_S_OK;
    }
    size_t len = wcslen(self->path) + 1u;
    LPWSTR copy = (LPWSTR)g_co_alloc(len * sizeof(WCHAR));
    if (!copy) return (HRESULT)0x8007000EL;
    memcpy(copy, self->path, len * sizeof(WCHAR));
    *out = copy;
    return A469_S_OK;
}
static HRESULT WINAPI gsi_get_attributes(GuestShellItem *self, DWORD mask, DWORD *out) {
    if (self->swap_vtbl_on_attrs) {
        self->lpVtbl = &g_gsi_alt_vtbl;
    }
    if (self->attrs_hr < 0) return self->attrs_hr;
    *out = self->attrs & mask;
    return A469_S_OK;
}

static const GuestShellItemVtbl g_gsi_vtbl = {
    gsi_qi, gsi_ref, gsi_ref, gsi_stub, gsi_stub,
    gsi_get_display_name, gsi_get_attributes, gsi_stub
};
static const GuestShellItemVtbl g_gsi_alt_vtbl = {
    gsi_qi, gsi_ref, gsi_ref, gsi_stub, gsi_stub,
    gsi_get_display_name, gsi_get_attributes, gsi_stub
};

static void init_shell_item(GuestShellItem *item, DWORD attrs, const WCHAR *path) {
    memset(item, 0, sizeof(*item));
    item->lpVtbl = &g_gsi_vtbl;
    item->attrs = attrs;
    item->attrs_hr = A469_S_OK;
    item->name_hr = A469_S_OK;
    item->path = path;
}

// ---- Guest IAssociationElement ----
typedef struct GuestAssocElem GuestAssocElem;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestAssocElem *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestAssocElem *);
    ULONG   (WINAPI *Release)(GuestAssocElem *);
    HRESULT (WINAPI *Slot3)(GuestAssocElem *);
    HRESULT (WINAPI *Slot4)(GuestAssocElem *);
    HRESULT (WINAPI *Slot5)(GuestAssocElem *);
    HRESULT (WINAPI *QueryExists)(GuestAssocElem *, DWORD, LPCWSTR);
} GuestAssocElemVtbl;

struct GuestAssocElem {
    const GuestAssocElemVtbl *lpVtbl;
    int has_no_smart_screen;
    DWORD query_exists_calls;
    int saw_process_view;
    int free_rejected;
    void *free_ptr_on_query;
    void *recurse_psi;
    int saw_unexpected_reentry;
};

static HRESULT WINAPI gae_qi(GuestAssocElem *self, const GUID *riid, void **ppv) {
    (void)self; (void)riid;
    if (ppv) *ppv = NULL;
    return A469_E_NOINTERFACE;
}
static ULONG WINAPI gae_ref(GuestAssocElem *self) { (void)self; return 1u; }
static HRESULT WINAPI gae_stub(GuestAssocElem *self) { (void)self; return A469_E_FAIL; }
static HRESULT WINAPI gae_query_exists(GuestAssocElem *self, DWORD aq, LPCWSTR extra) {
    self->query_exists_calls++;
    if (extra != NULL) {
        HANDLE heap = GetProcessHeap();
        SIZE_T expected = (wcslen(L"NoSmartScreen") + 1u) * sizeof(WCHAR);
        if (HeapSize(heap, 0u, extra) == expected) {
            self->saw_process_view = 1;
        }
        if (!HeapFree(heap, 0u, (void *)(uintptr_t)extra)) {
            self->free_rejected = 1;
        }
    }
    if (self->free_ptr_on_query != NULL) {
        void *p = self->free_ptr_on_query;
        self->free_ptr_on_query = NULL;
        HeapFree(GetProcessHeap(), 0u, p);
    }
    if (self->recurse_psi != NULL && g_smart_fn != NULL) {
        HRESULT hr = g_smart_fn(self->recurse_psi, NULL, NULL, NULL, self, FALSE);
        if (hr == A469_E_UNEXPECTED) {
            self->saw_unexpected_reentry = 1;
        }
        return A469_HR_NO_ASSOC;
    }
    if (aq == A469_AQ_DIRECT && extra != NULL && wcscmp(extra, L"NoSmartScreen") == 0) {
        return self->has_no_smart_screen ? A469_S_OK : A469_HR_NO_ASSOC;
    }
    return A469_HR_NO_ASSOC;
}

static const GuestAssocElemVtbl g_gae_vtbl = {
    gae_qi, gae_ref, gae_ref, gae_stub, gae_stub, gae_stub, gae_query_exists
};

static void init_assoc_elem(GuestAssocElem *pae, int has_no_smart_screen) {
    memset(pae, 0, sizeof(*pae));
    pae->lpVtbl = &g_gae_vtbl;
    pae->has_no_smart_screen = has_no_smart_screen;
}

// ---- Guest Site (IServiceProvider + IOleWindow + IObjectWithSite + IProcessCreationProperties) ----
typedef struct GuestSite GuestSite;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestSite *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestSite *);
    ULONG   (WINAPI *Release)(GuestSite *);
    HRESULT (WINAPI *Slot3)(GuestSite *, const void *, const GUID *, void **);
    HRESULT (WINAPI *GetSite)(GuestSite *, const GUID *, void **);
    HRESULT (WINAPI *Slot5)(GuestSite *);
    HRESULT (WINAPI *Slot6)(GuestSite *);
    HRESULT (WINAPI *Slot7)(GuestSite *);
    HRESULT (WINAPI *Slot8)(GuestSite *);
    HRESULT (WINAPI *Slot9)(GuestSite *);
    HRESULT (WINAPI *UpdateAttribute)(GuestSite *, ULONGLONG, const void *, SIZE_T);
} GuestSiteVtbl;

struct GuestSite {
    const GuestSiteVtbl *lpVtbl;
    int grant_no_zone_checks;
    void *bad_sp_ptr;
    void *bad_pcp_ptr;
    HWND hwnd;
    GuestSite *parent_site;
    void *free_ptr_on_qs;
    int free_self_on_update;
    DWORD claim_calls;
    ULONGLONG last_attr;
    SIZE_T last_size;
    int claim_view_ok;
    int claim_free_rejected;
    DWORD release_calls;
    DWORD get_window_calls;
};

static HRESULT WINAPI gs_qi(GuestSite *self, const GUID *riid, void **ppv) {
    if (self->bad_sp_ptr != NULL && guid_eq(riid, &kIID_IServiceProvider)) {
        *ppv = self->bad_sp_ptr;
        return A469_S_OK;
    }
    if (self->bad_pcp_ptr != NULL && guid_eq(riid, &kIID_ProcessCreationProps)) {
        *ppv = self->bad_pcp_ptr;
        return A469_S_OK;
    }
    if (guid_eq(riid, &kIID_IUnknown) ||
        guid_eq(riid, &kIID_IServiceProvider) ||
        guid_eq(riid, &kIID_ProcessCreationProps) ||
        (self->hwnd != NULL && guid_eq(riid, &kIID_IOleWindow)) ||
        (self->parent_site != NULL && guid_eq(riid, &kIID_IObjectWithSite))) {
        *ppv = self;
        return A469_S_OK;
    }
    if (ppv) *ppv = NULL;
    return A469_E_NOINTERFACE;
}
static ULONG WINAPI gs_ref(GuestSite *self) { (void)self; return 1u; }
static ULONG WINAPI gs_release(GuestSite *self) {
    self->release_calls++;
    return 1u;
}
static HRESULT WINAPI gs_stub(GuestSite *self) { (void)self; return A469_E_FAIL; }
static HRESULT WINAPI gs_slot3(
    GuestSite *self, const void *a1, const GUID *a2, void **a3) {
    if (a2 == NULL && a3 == NULL && a1 != NULL) {
        self->get_window_calls++;
        *(HWND *)(uintptr_t)a1 = self->hwnd;
        return A469_S_OK;
    }
    if (self->free_ptr_on_qs != NULL) {
        void *p = self->free_ptr_on_qs;
        self->free_ptr_on_qs = NULL;
        HeapFree(GetProcessHeap(), 0u, p);
    }
    const GUID *sid = (const GUID *)a1;
    if (self->grant_no_zone_checks && guid_eq(sid, &kSID_ExecuteNoZoneChecks)) {
        *a3 = self;
        return A469_S_OK;
    }
    if (a3) *a3 = NULL;
    return A469_E_NOINTERFACE;
}
static HRESULT WINAPI gs_get_site(GuestSite *self, const GUID *iid, void **ppv) {
    (void)iid;
    if (self->parent_site != NULL) {
        *ppv = self->parent_site;
        return A469_S_OK;
    }
    if (ppv) *ppv = NULL;
    return A469_E_FAIL;
}
static HRESULT WINAPI gs_update_attr(
    GuestSite *self, ULONGLONG attr, const void *buf, SIZE_T size) {
    self->claim_calls++;
    self->last_attr = attr;
    self->last_size = size;
    if (buf != NULL && size == A469_ORIGIN_CLAIM_SIZE) {
        HANDLE heap = GetProcessHeap();
        if (HeapSize(heap, 0u, buf) == A469_ORIGIN_CLAIM_SIZE) {
            self->claim_view_ok = 1;
        }
        if (!HeapFree(heap, 0u, (void *)(uintptr_t)buf)) {
            self->claim_free_rejected = 1;
        }
    }
    if (self->free_self_on_update) {
        HeapFree(GetProcessHeap(), 0u, self);
    }
    return A469_S_OK;
}

static const GuestSiteVtbl g_gs_vtbl = {
    gs_qi, gs_ref, gs_release, gs_slot3, gs_get_site,
    gs_stub, gs_stub, gs_stub, gs_stub, gs_stub,
    gs_update_attr
};

static void init_site(GuestSite *site, int grant_no_zone_checks) {
    memset(site, 0, sizeof(*site));
    site->lpVtbl = &g_gs_vtbl;
    site->grant_no_zone_checks = grant_no_zone_checks;
}

static int set_zone_1806_raw(DWORD zone, DWORD reg_type, const BYTE *data, DWORD cb, int remove_val) {
    WCHAR subkey[128];
    swprintf(subkey, 128,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\Zones\\%lu",
        (unsigned long)zone);
    HKEY hk = NULL;
    if (RegCreateKeyExW(HKEY_CURRENT_USER, subkey, 0u, NULL, 0u,
                        KEY_SET_VALUE | KEY_QUERY_VALUE, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc;
    if (remove_val) {
        rc = RegDeleteValueW(hk, L"1806");
        if (rc == ERROR_FILE_NOT_FOUND) rc = ERROR_SUCCESS;
    } else {
        rc = RegSetValueExW(hk, L"1806", 0u, reg_type, data, cb);
    }
    RegCloseKey(hk);
    return rc == ERROR_SUCCESS;
}

static int set_zone_1806(DWORD zone, DWORD policy, int remove_val) {
    return set_zone_1806_raw(zone, REG_DWORD, (const BYTE *)&policy, (DWORD)sizeof(policy), remove_val);
}

static HANDLE make_il_token(DWORD rid, SECURITY_IMPERSONATION_LEVEL imp_level) {
    HANDLE proc_tok = NULL;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &proc_tok)) {
        return NULL;
    }
    HANDLE dup = NULL;
    BOOL ok = DuplicateTokenEx(
        proc_tok, TOKEN_ALL_ACCESS, NULL, imp_level, TokenImpersonation, &dup);
    CloseHandle(proc_tok);
    if (!ok || !dup) return NULL;

    BYTE sid[12];
    memset(sid, 0, sizeof(sid));
    sid[0] = 1u;
    sid[1] = 1u;
    sid[7] = 16u;
    memcpy(sid + 8, &rid, 4u);

    TOKEN_MANDATORY_LABEL tml;
    memset(&tml, 0, sizeof(tml));
    tml.Label.Sid = (PSID)sid;
    tml.Label.Attributes = SE_GROUP_INTEGRITY;
    if (!SetTokenInformation(dup, (TOKEN_INFORMATION_CLASS)A469_TOKEN_INTEGRITY_LEVEL,
                             &tml, (DWORD)sizeof(tml))) {
        CloseHandle(dup);
        return NULL;
    }
    return dup;
}

static HANDLE make_restricted_tok(
    FnCreateRestrictedToken p_create_rest,
    HANDLE base_tok,
    int disable_user,
    int add_restrict_sid
) {
    static BYTE user_sid[12] = { 1u, 1u, 0u, 0u, 0u, 0u, 0u, 5u, 0xE8u, 0x03u, 0u, 0u };
    static BYTE rest_sid[12] = { 1u, 1u, 0u, 0u, 0u, 0u, 0u, 5u, 12u, 0u, 0u, 0u };
    SID_AND_ATTRIBUTES dis = { (PSID)user_sid, 0u };
    SID_AND_ATTRIBUTES res = { (PSID)rest_sid, 0u };
    HANDLE out = NULL;
    if (!p_create_rest(
            base_tok, 0u,
            disable_user ? 1u : 0u, disable_user ? &dis : NULL,
            0u, NULL,
            add_restrict_sid ? 1u : 0u, add_restrict_sid ? &res : NULL,
            &out)) {
        return NULL;
    }
    return out;
}

static int write_small_file(const WCHAR *path, const char *bytes, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0u;
    BOOL ok = WriteFile(h, bytes, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

int main(void) {
    HMODULE ws = LoadLibraryA("windows.storage.dll");
    CHECK(ws != NULL);
    HMODULE sh32 = LoadLibraryA("shell32.dll");
    CHECK(sh32 != NULL);
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole != NULL);
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(adv != NULL);

    g_co_alloc = (FnCoTaskMemAlloc)GetProcAddress(ole, "CoTaskMemAlloc");
    g_co_free = (FnCoTaskMemFree)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(g_co_alloc != NULL && g_co_free != NULL);

    FnCheckSmartScreenWithAltFile p_smart =
        (FnCheckSmartScreenWithAltFile)GetProcAddress(ws, "CheckSmartScreenWithAltFile");
    FnPathContainedKnownFolder p_known_named =
        (FnPathContainedKnownFolder)GetProcAddress(
            ws, "PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage");
    FnPathContainedKnownFolder p_known_ord9 =
        (FnPathContainedKnownFolder)GetProcAddress(ws, (LPCSTR)(uintptr_t)9);
    FnQueryStorageAccessForToken p_query_tok =
        (FnQueryStorageAccessForToken)GetProcAddress(
            ws, "QueryStorageAccess_FullTrustCaller_ForToken");
    FnSHCreateItemFromParsingName p_parse_item =
        (FnSHCreateItemFromParsingName)GetProcAddress(sh32, "SHCreateItemFromParsingName");
    FnSHGetKnownFolderPath p_get_kf =
        (FnSHGetKnownFolderPath)GetProcAddress(sh32, "SHGetKnownFolderPath");
    FnCreateRestrictedToken p_create_rest =
        (FnCreateRestrictedToken)(void *)GetProcAddress(adv, "CreateRestrictedToken");

    CHECK(p_smart != NULL);
    CHECK(p_known_named != NULL);
    CHECK(p_known_ord9 == p_known_named);
    CHECK(p_query_tok != NULL);
    CHECK(p_parse_item != NULL);
    CHECK(p_get_kf != NULL);
    CHECK(p_create_rest != NULL);
    g_smart_fn = p_smart;

    HANDLE heap = GetProcessHeap();
    void *no_access = VirtualAlloc(NULL, 0x4000u, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(no_access != NULL);

    // ------------------------------------------------------------------------
    // 1. CheckSmartScreenWithAltFile
    // ------------------------------------------------------------------------
    {
        DWORD pid = GetCurrentProcessId();
        CreateDirectoryW(L"C:\\Temp", NULL);
        WCHAR exe_path[128];
        WCHAR txt_path[128];
        swprintf(exe_path, 128, L"C:\\Temp\\zero_sassoc469_%lu.exe", (unsigned long)pid);
        swprintf(txt_path, 128, L"C:\\Temp\\zero_sassoc469_%lu.txt", (unsigned long)pid);
        CHECK(write_small_file(exe_path, "MZ", 2u));
        CHECK(write_small_file(txt_path, "ok", 2u));

        void *real_exe_item = NULL;
        void *real_txt_item = NULL;
        CHECK(p_parse_item(exe_path, NULL, &kIID_IShellItem, &real_exe_item) == A469_S_OK);
        CHECK(p_parse_item(txt_path, NULL, &kIID_IShellItem, &real_txt_item) == A469_S_OK);
        CHECK(real_exe_item != NULL && real_txt_item != NULL);

        GuestAssocElem pae_default;
        GuestAssocElem pae_bypass;
        init_assoc_elem(&pae_default, 0);
        init_assoc_elem(&pae_bypass, 1);

        // 1a. Zone 0 DISALLOW: dangerous .exe -> 0xFFFFFFFE, safe .txt -> S_OK.
        CHECK(set_zone_1806(0u, A469_URLPOLICY_DISALLOW, 0));
        CHECK(p_smart(real_exe_item, NULL, NULL, NULL, &pae_default, FALSE) == A469_HR_ZONE_BLOCKED);
        CHECK(pae_default.saw_process_view == 1 && pae_default.free_rejected == 1);
        CHECK(p_smart(real_txt_item, NULL, NULL, NULL, &pae_default, FALSE) == A469_S_OK);

        // 1b. Bypasses under Zone 0 DISALLOW:
        CHECK(SetEnvironmentVariableW(L"SEE_MASK_NOZONECHECKS", L"1"));
        CHECK(p_smart(real_exe_item, NULL, NULL, NULL, &pae_default, FALSE) == A469_S_OK);
        CHECK(SetEnvironmentVariableW(L"SEE_MASK_NOZONECHECKS", NULL));

        GuestSite site_bypass;
        init_site(&site_bypass, 1);
        CHECK(p_smart(real_exe_item, NULL, NULL, &site_bypass, &pae_default, FALSE) == A469_S_OK);
        CHECK(p_smart(real_exe_item, NULL, NULL, NULL, &pae_bypass, FALSE) == A469_S_OK);

        GuestShellItem folder_item;
        init_shell_item(&folder_item, A469_SFGAO_FILESYSTEM | A469_SFGAO_FOLDER, exe_path);
        CHECK(p_smart(&folder_item, NULL, NULL, NULL, &pae_default, FALSE) == A469_S_OK);
        CHECK(folder_item.get_name_calls == 0u);

        GuestShellItem fail_item;
        init_shell_item(&fail_item, A469_SFGAO_FILESYSTEM, exe_path);
        fail_item.name_hr = A469_E_FAIL;
        CHECK(p_smart(&fail_item, NULL, NULL, NULL, &pae_default, FALSE) == A469_E_FAIL);

        // 1c. Zone 0 QUERY: existing .exe -> 0x800704C7; safe .txt -> S_OK + ProcessView origin claim.
        CHECK(set_zone_1806(0u, A469_URLPOLICY_QUERY, 0));
        GuestSite site_claim;
        init_site(&site_claim, 0);
        CHECK(p_smart(real_exe_item, NULL, L"https://example.invalid/", &site_claim,
                      &pae_default, FALSE) == A469_HR_CANCELLED);
        CHECK(p_smart(real_txt_item, NULL, L"https://example.invalid/", &site_claim,
                      &pae_default, FALSE) == A469_S_OK);
        CHECK(site_claim.claim_calls == 1u);
        CHECK(site_claim.last_attr == A469_ORIGIN_CLAIM_ATTR);
        CHECK(site_claim.last_size == A469_ORIGIN_CLAIM_SIZE);
        CHECK(site_claim.claim_view_ok == 1 && site_claim.claim_free_rejected == 1);

        // 1d. Alt-file second pass: Zone 0 ALLOW on psi, Zone 3 DISALLOW on UNC .exe alt-file.
        CHECK(set_zone_1806(0u, A469_URLPOLICY_ALLOW, 0));
        CHECK(set_zone_1806(3u, A469_URLPOLICY_DISALLOW, 0));
        CHECK(p_smart(real_txt_item, L"\\\\untrusted.invalid\\share\\run.exe",
                      NULL, NULL, &pae_default, FALSE) == A469_HR_ZONE_BLOCKED);

        // 1e. Fail-closed zone policy & malformed path checks.
        CHECK(set_zone_1806(0u, 0u, 1));
        CHECK(set_zone_1806(3u, 0u, 1));
        CHECK(p_smart(real_txt_item, NULL, NULL, NULL, NULL, FALSE) < 0);

        {
            const WCHAR bad_sz[] = L"0";
            CHECK(set_zone_1806_raw(0u, REG_SZ, (const BYTE *)bad_sz, (DWORD)sizeof(bad_sz), 0));
            CHECK(p_smart(real_txt_item, NULL, NULL, NULL, NULL, FALSE) == A469_E_FAIL);
        }
        {
            const DWORD bad_policies[4] = { 2u, 4u, 0x00000010u, 0xFFFFFFF0u };
            for (size_t i = 0u; i < 4u; ++i) {
                CHECK(set_zone_1806(0u, bad_policies[i], 0));
                CHECK(p_smart(real_txt_item, NULL, NULL, NULL, NULL, FALSE) == A469_E_FAIL);
            }
        }
        CHECK(set_zone_1806(0u, A469_URLPOLICY_ALLOW, 0));
        {
            GuestShellItem null_name_item;
            init_shell_item(&null_name_item, A469_SFGAO_FILESYSTEM, txt_path);
            null_name_item.return_null_name = 1;
            CHECK(p_smart(&null_name_item, NULL, NULL, NULL, NULL, FALSE) == A469_E_POINTER);

            GuestShellItem empty_name_item;
            init_shell_item(&empty_name_item, A469_SFGAO_FILESYSTEM, L"");
            CHECK(p_smart(&empty_name_item, NULL, NULL, NULL, NULL, FALSE) == A469_E_INVALIDARG);

            GuestShellItem ctrl_name_item;
            init_shell_item(&ctrl_name_item, A469_SFGAO_FILESYSTEM, L"C:\\Temp\\bad\x0001" L".txt");
            CHECK(p_smart(&ctrl_name_item, NULL, NULL, NULL, NULL, FALSE) == A469_E_INVALIDARG);

            CHECK(p_smart(real_txt_item, L"", NULL, NULL, NULL, FALSE) == A469_E_INVALIDARG);
            CHECK(p_smart(real_txt_item, L"C:\\Temp\\bad\x0001" L".txt", NULL, NULL, NULL, FALSE)
                  == A469_E_INVALIDARG);
        }

        // 1f. MethodWatch & InputWatch cross-callback revocation + malformed COM return checks.
        {
            // punkSite::QueryService frees heap-allocated pae -> E_POINTER.
            GuestAssocElem *heap_pae =
                (GuestAssocElem *)HeapAlloc(heap, 0u, sizeof(GuestAssocElem));
            CHECK(heap_pae != NULL);
            init_assoc_elem(heap_pae, 0);
            GuestSite site_kill_pae;
            init_site(&site_kill_pae, 0);
            site_kill_pae.free_ptr_on_qs = heap_pae;
            CHECK(p_smart(real_txt_item, NULL, NULL, &site_kill_pae, heap_pae, FALSE)
                  == A469_E_POINTER);

            // pae::QueryExists frees heap-allocated psi -> E_POINTER.
            GuestShellItem *heap_psi =
                (GuestShellItem *)HeapAlloc(heap, 0u, sizeof(GuestShellItem));
            CHECK(heap_psi != NULL);
            init_shell_item(heap_psi, A469_SFGAO_FILESYSTEM, txt_path);
            GuestAssocElem pae_kill_psi;
            init_assoc_elem(&pae_kill_psi, 0);
            pae_kill_psi.free_ptr_on_query = heap_psi;
            CHECK(p_smart(heap_psi, NULL, NULL, NULL, &pae_kill_psi, FALSE) == A469_E_POINTER);

            // psi::GetAttributes swaps vtable -> E_POINTER before GetDisplayName.
            GuestShellItem swap_item;
            init_shell_item(&swap_item, A469_SFGAO_FILESYSTEM, txt_path);
            swap_item.swap_vtbl_on_attrs = 1;
            CHECK(p_smart(&swap_item, NULL, NULL, NULL, NULL, FALSE) == A469_E_POINTER);
            CHECK(swap_item.get_name_calls == 0u);

            // psi::GetDisplayName frees heap-allocated pszAltFile -> InputWatch catches E_POINTER.
            size_t alt_bytes = (wcslen(txt_path) + 1u) * sizeof(WCHAR);
            WCHAR *heap_alt = (WCHAR *)HeapAlloc(heap, 0u, alt_bytes);
            CHECK(heap_alt != NULL);
            memcpy(heap_alt, txt_path, alt_bytes);
            GuestShellItem kill_alt_item;
            init_shell_item(&kill_alt_item, A469_SFGAO_FILESYSTEM, txt_path);
            kill_alt_item.free_ptr_on_get_name = heap_alt;
            CHECK(p_smart(&kill_alt_item, heap_alt, NULL, NULL, NULL, FALSE) == A469_E_POINTER);

            // Short 4-byte HeapAlloc string with no NUL inside extent -> E_POINTER.
            WCHAR *short_alt = (WCHAR *)HeapAlloc(heap, 0u, 4u);
            CHECK(short_alt != NULL);
            short_alt[0] = L'C';
            short_alt[1] = L':';
            CHECK(p_smart(real_txt_item, short_alt, NULL, NULL, NULL, FALSE) == A469_E_POINTER);
            CHECK(HeapFree(heap, 0u, short_alt));

            // Reentrancy depth cap hits E_UNEXPECTED.
            GuestAssocElem pae_rec;
            init_assoc_elem(&pae_rec, 0);
            pae_rec.recurse_psi = real_txt_item;
            (void)p_smart(real_txt_item, NULL, NULL, NULL, &pae_rec, FALSE);
            CHECK(pae_rec.saw_unexpected_reentry == 1);
        }
        {
            CHECK(set_zone_1806(0u, A469_URLPOLICY_QUERY, 0));

            // psi::GetDisplayName frees heap-allocated punkSite (+ ABA reuse) -> E_POINTER.
            GuestSite *heap_site = (GuestSite *)HeapAlloc(heap, 0u, sizeof(GuestSite));
            CHECK(heap_site != NULL);
            init_site(heap_site, 0);
            GuestShellItem kill_site_item;
            init_shell_item(&kill_site_item, A469_SFGAO_FILESYSTEM, txt_path);
            kill_site_item.free_ptr_on_get_name = heap_site;
            kill_site_item.aba_realloc_size = sizeof(GuestSite);
            CHECK(p_smart(&kill_site_item, NULL, NULL, heap_site, NULL, FALSE) == A469_E_POINTER);

            // Hostile QI returning unmapped IServiceProvider / IProcessCreationProperties -> E_POINTER.
            GuestSite bad_sp;
            init_site(&bad_sp, 0);
            bad_sp.bad_sp_ptr = no_access;
            CHECK(p_smart(real_txt_item, NULL, NULL, &bad_sp, NULL, FALSE) == A469_E_POINTER);

            GuestSite bad_pcp;
            init_site(&bad_pcp, 0);
            bad_pcp.bad_pcp_ptr = no_access;
            CHECK(p_smart(real_txt_item, NULL, NULL, &bad_pcp, NULL, FALSE) == A469_E_POINTER);

            // Cyclic IObjectWithSite chain terminates cleanly; 2-hop parent IOleWindow resolves.
            GuestSite cyc_a, cyc_b;
            init_site(&cyc_a, 0);
            init_site(&cyc_b, 0);
            cyc_a.parent_site = &cyc_b;
            cyc_b.parent_site = &cyc_a;
            CHECK(p_smart(real_txt_item, NULL, NULL, &cyc_a, NULL, FALSE) == A469_S_OK);

            GuestSite parent_win, child_site;
            init_site(&parent_win, 0);
            init_site(&child_site, 0);
            parent_win.hwnd = (HWND)(uintptr_t)0x1234u;
            child_site.parent_site = &parent_win;
            CHECK(p_smart(real_txt_item, NULL, NULL, &child_site, NULL, FALSE) == A469_S_OK);
            CHECK(parent_win.get_window_calls == 1u);
            CHECK(parent_win.release_calls >= 2u);

            // UpdateAttribute freeing heap-allocated p_attr -> GuardedCom skips Release safely.
            GuestSite *self_free_site = (GuestSite *)HeapAlloc(heap, 0u, sizeof(GuestSite));
            CHECK(self_free_site != NULL);
            init_site(self_free_site, 0);
            self_free_site->free_self_on_update = 1;
            CHECK(p_smart(real_txt_item, NULL, NULL, self_free_site, NULL, FALSE) == A469_S_OK);

            CHECK(set_zone_1806(0u, 0u, 1));
        }

        // 1g. Negative pointers.
        CHECK(p_smart(NULL, NULL, NULL, NULL, NULL, FALSE) == A469_E_POINTER);
        CHECK(p_smart(no_access, NULL, NULL, NULL, NULL, FALSE) == A469_E_POINTER);
        CHECK(p_smart(real_txt_item, (LPCWSTR)no_access, NULL, NULL, NULL, FALSE) == A469_E_POINTER);
        CHECK(p_smart(real_txt_item, NULL, NULL, no_access, NULL, FALSE) == A469_E_POINTER);
        CHECK(p_smart(real_txt_item, NULL, NULL, NULL, no_access, FALSE) == A469_E_POINTER);

        // Release real shell items.
        typedef ULONG (WINAPI *FnRelease)(void *);
        FnRelease rel_exe = ((FnRelease *)*(void **)real_exe_item)[2];
        FnRelease rel_txt = ((FnRelease *)*(void **)real_txt_item)[2];
        rel_exe(real_exe_item);
        rel_txt(real_txt_item);
        DeleteFileW(exe_path);
        DeleteFileW(txt_path);
    }

    // ------------------------------------------------------------------------
    // 2. PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage (#9)
    // 3. QueryStorageAccess_FullTrustCaller_ForToken
    // ------------------------------------------------------------------------
    {
        LPWSTR shots_dos = NULL;
        CHECK(p_get_kf(&kFOLDERID_Screenshots, A469_KF_FLAG_CREATE, NULL, &shots_dos) == A469_S_OK);
        CHECK(shots_dos != NULL);

        HANDLE h_dir = CreateFileW(
            shots_dos, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
        CHECK(h_dir != INVALID_HANDLE_VALUE);

        WCHAR nt_dir[512];
        DWORD nt_len = GetFinalPathNameByHandleW(h_dir, nt_dir, 512u, A469_VOLUME_NAME_NT);
        CloseHandle(h_dir);
        CHECK(nt_len > 0u && nt_len < 420u);

        WCHAR inside_nt[512];
        WCHAR upper_nt[512];
        WCHAR sibling_nt[512];
        WCHAR embedded_nt[512];
        WCHAR traversal_nt[512];
        WCHAR dos_query[512];
        swprintf(inside_nt, 512, L"%ls\\shot.png", nt_dir);
        swprintf(upper_nt, 512, L"%ls\\SHOT.PNG", nt_dir);
        for (size_t i = 0u; upper_nt[i] != 0; ++i) {
            if (upper_nt[i] >= L'a' && upper_nt[i] <= L'z') {
                upper_nt[i] = (WCHAR)(upper_nt[i] - L'a' + L'A');
            }
        }
        // ScreenshotsEvil is still inside the Pictures library. Test a
        // sibling of the library root instead.
        const WCHAR *last = wcsrchr(nt_dir, L'\\');
        CHECK(last && last > nt_dir);
        swprintf(sibling_nt, 512, L"%.*lsEvil\\shot.png", (int)(last - nt_dir), nt_dir);
        swprintf(embedded_nt, 512, L"\\Device\\HarddiskVolume2\\Fake%ls\\shot.png", nt_dir);
        swprintf(traversal_nt, 512, L"%ls\\..\\..\\Windows\\System32\\cmd.exe", nt_dir);
        swprintf(dos_query, 512, L"%ls\\shot.png", shots_dos);
        g_co_free(shots_dos);
        const WCHAR *outside_nt = L"\\Device\\HarddiskVolume1\\Windows\\System32\\notepad.exe";

        HANDLE med_tok = make_il_token(A469_IL_MEDIUM_RID, SecurityImpersonation);
        HANDLE low_tok = make_il_token(A469_IL_LOW_RID, SecurityImpersonation);
        HANDLE id_tok = make_il_token(A469_IL_MEDIUM_RID, SecurityIdentification);
        CHECK(med_tok != NULL && low_tok != NULL && id_tok != NULL);

        BOOL contained = -1, out2 = -1;
        CHECK(p_known_ord9(inside_nt, med_tok, &contained, &out2) == A469_S_OK);
        CHECK(contained == TRUE && out2 == FALSE);

        // Case-insensitive NT path match succeeds.
        CHECK(p_known_named(upper_nt, med_tok, &contained, &out2) == A469_S_OK);
        CHECK(contained == TRUE && out2 == FALSE);

        // Outside, sibling-prefix, embedded-substring, traversal, and DOS-style paths rejected.
        const WCHAR *rejected_paths[5] = {
            outside_nt, sibling_nt, embedded_nt, traversal_nt, dos_query
        };
        for (size_t i = 0u; i < 5u; ++i) {
            contained = -1;
            out2 = -1;
            CHECK(p_known_named(rejected_paths[i], med_tok, &contained, &out2) == A469_S_OK);
            CHECK(contained == FALSE && out2 == FALSE);
        }

        // Real guest backing for .library-ms targets vs regular file / missing / drive root / corrupt XML.
        {
            DWORD pid = GetCurrentProcessId();
            LPWSTR roaming_dos = NULL;
            CHECK(p_get_kf(&kFOLDERID_RoamingAppData, A469_KF_FLAG_CREATE, NULL, &roaming_dos)
                  == A469_S_OK);
            CHECK(roaming_dos != NULL);

            WCHAR dir_ms[512], dir_win[512], dir_libs[512], pic_lib[512];
            swprintf(dir_ms, 512, L"%ls\\Microsoft", roaming_dos);
            swprintf(dir_win, 512, L"%ls\\Microsoft\\Windows", roaming_dos);
            swprintf(dir_libs, 512, L"%ls\\Microsoft\\Windows\\Libraries", roaming_dos);
            swprintf(pic_lib, 512, L"%ls\\Pictures.library-ms", dir_libs);
            g_co_free(roaming_dos);
            CreateDirectoryW(dir_ms, NULL);
            CreateDirectoryW(dir_win, NULL);
            CreateDirectoryW(dir_libs, NULL);

            if (GetFileAttributesW(pic_lib) == INVALID_FILE_ATTRIBUTES) {
                WCHAR real_dir[128], fake_file[128];
                swprintf(real_dir, 128, L"C:\\Temp\\zero_sassoc469_lib_%lu", (unsigned long)pid);
                swprintf(fake_file, 128, L"C:\\Temp\\zero_sassoc469_file_%lu.txt", (unsigned long)pid);
                CreateDirectoryW(real_dir, NULL);
                CHECK(write_small_file(fake_file, "file", 4u));

                HANDLE h_real = CreateFileW(
                    real_dir, FILE_READ_ATTRIBUTES,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
                CHECK(h_real != INVALID_HANDLE_VALUE);
                WCHAR real_nt[512], real_query[512], file_query[512];
                DWORD rlen = GetFinalPathNameByHandleW(h_real, real_nt, 512u, A469_VOLUME_NAME_NT);
                CloseHandle(h_real);
                CHECK(rlen > 0u && rlen < 450u);
                swprintf(real_query, 512, L"%ls\\img.png", real_nt);
                swprintf(file_query, 512,
                    L"\\Device\\HarddiskVolume1\\Temp\\zero_sassoc469_file_%lu.txt\\child",
                    (unsigned long)pid);

                char xml[1024];
                int n = snprintf(xml, sizeof(xml),
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
                    "<libraryDescription xmlns=\"http://schemas.microsoft.com/windows/2009/library\">\n"
                    "  <searchConnectorDescriptionList>\n"
                    "    <searchConnectorDescription><simpleLocation><url>C:\\Temp\\zero_sassoc469_lib_%lu</url></simpleLocation></searchConnectorDescription>\n"
                    "    <searchConnectorDescription><simpleLocation><url>C:\\Temp\\zero_sassoc469_file_%lu.txt</url></simpleLocation></searchConnectorDescription>\n"
                    "    <searchConnectorDescription><simpleLocation><url>C:\\Temp\\zero_sassoc469_missing_%lu</url></simpleLocation></searchConnectorDescription>\n"
                    "    <searchConnectorDescription><simpleLocation><url>C:\\</url></simpleLocation></searchConnectorDescription>\n"
                    "  </searchConnectorDescriptionList>\n"
                    "</libraryDescription>\n",
                    (unsigned long)pid, (unsigned long)pid, (unsigned long)pid);
                CHECK(n > 0 && (size_t)n < sizeof(xml));
                CHECK(write_small_file(pic_lib, xml, (DWORD)n));

                CHECK(p_known_named(real_query, med_tok, &contained, &out2) == A469_S_OK);
                CHECK(contained == TRUE);
                CHECK(p_known_named(file_query, med_tok, &contained, &out2) == A469_S_OK);
                CHECK(contained == FALSE);
                CHECK(p_known_named(outside_nt, med_tok, &contained, &out2) == A469_S_OK);
                CHECK(contained == FALSE);

                // Corrupt / DOCTYPE / commented-out XML fails closed.
                char bad_xml[512];
                int bn = snprintf(bad_xml, sizeof(bad_xml),
                    "<!DOCTYPE foo><libraryDescription><!-- <simpleLocation><url>C:\\Temp\\zero_sassoc469_lib_%lu</url></simpleLocation> --></libraryDescription>",
                    (unsigned long)pid);
                CHECK(bn > 0 && (size_t)bn < sizeof(bad_xml));
                CHECK(write_small_file(pic_lib, bad_xml, (DWORD)bn));
                CHECK(p_known_named(real_query, med_tok, &contained, &out2) == A469_S_OK);
                CHECK(contained == FALSE);

                DeleteFileW(pic_lib);
                DeleteFileW(fake_file);
                RemoveDirectoryW(real_dir);
            }
        }

        // Low-IL target token denied access to manifested known folders.
        CHECK(p_known_named(inside_nt, low_tok, &contained, &out2) == A469_S_OK);
        CHECK(contained == FALSE && out2 == FALSE);

        // Invalid token and Identification-level token rejected.
        CHECK(p_known_named(inside_nt, NULL, &contained, &out2) == A469_HR_INVALID_HANDLE);
        CHECK(p_known_named(inside_nt, id_tok, &contained, &out2) == A469_HR_BAD_IMP_LEVEL);

        // QueryStorageAccess_FullTrustCaller_ForToken contracts.
        BOOL has_access = -1;
        CHECK(p_query_tok(med_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_S_OK);
        CHECK(has_access == TRUE);

        CHECK(p_query_tok(med_tok, NULL, &has_access) == A469_S_OK);
        CHECK(has_access == TRUE);

        CHECK(p_query_tok(low_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_S_OK);
        CHECK(has_access == FALSE);

        CHECK(p_query_tok(NULL, L"C:\\Temp\\probe.txt", &has_access) == A469_HR_INVALID_HANDLE);
        CHECK(has_access == FALSE);

        CHECK(p_query_tok(id_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_HR_BAD_IMP_LEVEL);
        CHECK(has_access == FALSE);

        // Verified token identity & handle-access regressions:
        // query-only primary/impersonation tokens, missing TOKEN_IMPERSONATE,
        // pseudo-handles, non-token handles, restricted & deny-only-user tokens.
        {
            HANDLE q_primary = NULL;
            CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &q_primary));
            CHECK(p_query_tok(q_primary, L"C:\\Temp\\probe.txt", &has_access) == A469_E_ACCESSDENIED);
            CHECK(p_known_named(inside_nt, q_primary, &contained, &out2) == A469_E_ACCESSDENIED);
            CloseHandle(q_primary);

            HANDLE q_imp = NULL;
            CHECK(DuplicateTokenEx(med_tok, TOKEN_QUERY, NULL, SecurityImpersonation,
                                   TokenImpersonation, &q_imp));
            CHECK(p_query_tok(q_imp, L"C:\\Temp\\probe.txt", &has_access) == A469_E_ACCESSDENIED);
            CHECK(p_known_named(inside_nt, q_imp, &contained, &out2) == A469_E_ACCESSDENIED);
            CloseHandle(q_imp);

            HANDLE no_imp_right = NULL;
            CHECK(DuplicateTokenEx(med_tok, TOKEN_QUERY | TOKEN_DUPLICATE, NULL,
                                   SecurityImpersonation, TokenImpersonation, &no_imp_right));
            CHECK(p_query_tok(no_imp_right, L"C:\\Temp\\probe.txt", &has_access) == A469_E_ACCESSDENIED);
            CHECK(p_known_named(inside_nt, no_imp_right, &contained, &out2) == A469_E_ACCESSDENIED);
            CloseHandle(no_imp_right);

            CHECK(p_query_tok((HANDLE)(intptr_t)-4, L"C:\\Temp\\probe.txt", &has_access)
                  == A469_E_ACCESSDENIED);
            CHECK(p_query_tok((HANDLE)(intptr_t)-6, L"C:\\Temp\\probe.txt", &has_access)
                  == A469_E_ACCESSDENIED);

            HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
            CHECK(ev != NULL);
            CHECK(p_query_tok(ev, L"C:\\Temp\\probe.txt", &has_access) == A469_HR_INVALID_HANDLE);
            CHECK(p_known_named(inside_nt, ev, &contained, &out2) == A469_HR_INVALID_HANDLE);
            CloseHandle(ev);

            HANDLE rest_tok = make_restricted_tok(p_create_rest, med_tok, 0, 1);
            HANDLE deny_user_tok = make_restricted_tok(p_create_rest, med_tok, 1, 0);
            CHECK(rest_tok != NULL && deny_user_tok != NULL);

            CHECK(p_query_tok(rest_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_S_OK);
            CHECK(has_access == FALSE);
            CHECK(p_known_named(inside_nt, rest_tok, &contained, &out2) == A469_S_OK);
            CHECK(contained == FALSE);

            CHECK(p_query_tok(deny_user_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_S_OK);
            CHECK(has_access == FALSE);
            CHECK(p_known_named(inside_nt, deny_user_tok, &contained, &out2) == A469_S_OK);
            CHECK(contained == FALSE);

            // Restricted Medium-IL caller thread impersonation fails full-trust gate.
            CHECK(SetThreadToken(NULL, rest_tok));
            CHECK(p_known_named(inside_nt, med_tok, &contained, &out2) == A469_E_ACCESSDENIED);
            CHECK(p_query_tok(med_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_E_ACCESSDENIED);
            CHECK(RevertToSelf());

            CloseHandle(rest_tok);
            CloseHandle(deny_user_tok);
        }

        // Low-IL caller thread impersonation fails full-trust gate with E_ACCESSDENIED.
        CHECK(SetThreadToken(NULL, low_tok));
        CHECK(p_known_named(inside_nt, med_tok, &contained, &out2) == A469_E_ACCESSDENIED);
        CHECK(p_query_tok(med_tok, L"C:\\Temp\\probe.txt", &has_access) == A469_E_ACCESSDENIED);
        CHECK(RevertToSelf());

        // Negative & short-heap output pointer checks (OutputSpan).
        CHECK(p_known_named(inside_nt, med_tok, NULL, &out2) == A469_E_POINTER);
        CHECK(p_known_named(inside_nt, med_tok, &contained, NULL) == A469_E_POINTER);
        CHECK(p_known_named(inside_nt, med_tok, (BOOL *)no_access, &out2) == A469_E_POINTER);
        CHECK(p_query_tok(med_tok, L"C:\\Temp\\probe.txt", NULL) == A469_E_POINTER);
        CHECK(p_query_tok(med_tok, L"C:\\Temp\\probe.txt", (BOOL *)no_access) == A469_E_POINTER);
        CHECK(p_query_tok(med_tok, (LPCWSTR)no_access, &has_access) == A469_E_POINTER);

        BOOL *tiny_out = (BOOL *)HeapAlloc(heap, 0u, 2u);
        CHECK(tiny_out != NULL);
        CHECK(p_known_named(inside_nt, med_tok, tiny_out, &out2) == A469_E_POINTER);
        CHECK(p_known_named(inside_nt, med_tok, &contained, tiny_out) == A469_E_POINTER);
        CHECK(p_query_tok(med_tok, L"C:\\Temp\\probe.txt", tiny_out) == A469_E_POINTER);
        CHECK(HeapFree(heap, 0u, tiny_out));

        CloseHandle(med_tok);
        CloseHandle(low_tok);
        CloseHandle(id_tok);
    }

    CHECK(VirtualFree(no_access, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(sh32));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_sassoc469");
    return 0;
}
