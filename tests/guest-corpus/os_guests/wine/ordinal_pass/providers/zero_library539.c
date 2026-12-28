// Dynamic Win64 guest checks for windows.storage.dll verified guest-local export:
//   DataAccessCaches_InvalidateForLibrary (named-only; Win11 #170, RVA 0x2785d0)
// and its DeniedPathCache interaction with:
//   QueryStorageAccess_FullTrustCaller_ForToken (named-only; Win11 #371, RVA 0x338990)
//
// Verified against retail AMD64 windows.storage.dll 10.0.26100.863 + matched PDB
// {3D78230D-F041-182A-BEE0-3363FBB75385}:
//   - DataAccessCaches_InvalidateForLibrary (0x1802785d0): checks
//     ValidatedPathCache::s_pCache != nullptr (0x1807abfa8), then calls
//     IsLibrary(IShellItem*) (0x1800eedf4) which QIs IID_IShellItem2
//     {7e9fb0d3-919f-4307-ab2e-9b1860310c93} and invokes IShellItem2::GetCLSID
//     (slot 14, +0x70) with PKEY_NamespaceCLSID
//     {28636aa6-953d-11d2-b5d6-00c04fd918d0}, 6, comparing against
//     CLSID_LibraryFolder {a5a3563a-5755-4a6f-854e-afa3230b199f}, releases
//     IShellItem2, and if matching clears ValidatedPathCache / DeniedPathCache
//     under ValidatedPathCache::s_srwlock via ValidatedPathCache::ClearAll
//     (0x1805116e0).
//   - CApplicationPathAccess::_CheckPathAccess (0x180220854): consults
//     DeniedPathCache_IsPathDeniedForPackage (0x18022132c) for low-IL tokens
//     and inserts exact denied paths via ValidatedPathCache::AddDeniedPathForPackage
//     (0x180511448), so exact denials persist across SHSetKnownFolderPath
//     redirection until invalidated.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define L539_S_OK                   ((HRESULT)0x00000000L)
#define L539_E_NOINTERFACE          ((HRESULT)0x80004002L)
#define L539_E_FAIL                 ((HRESULT)0x80004005L)

#define L539_IL_LOW_RID             0x00001000u
#define L539_IL_MEDIUM_RID          0x00002000u
#define L539_TOKEN_INTEGRITY_LEVEL  25u

typedef struct {
    GUID fmtid;
    DWORD pid;
} GuestPropertyKey;

typedef char check_guid_size[sizeof(GUID) == 16u ? 1 : -1];
typedef char check_pkey_size[sizeof(GuestPropertyKey) == 20u ? 1 : -1];

typedef void    (WINAPI *FnInvalidateForLibrary)(void *psi);
typedef HRESULT (WINAPI *FnQueryStorageAccessForToken)(
    HANDLE token, LPCWSTR path, BOOL *has_access);
typedef HRESULT (WINAPI *FnSHGetKnownFolderPath)(
    const GUID *rfid, DWORD flags, HANDLE token, LPWSTR *out_path);
typedef HRESULT (WINAPI *FnSHSetKnownFolderPath)(
    const GUID *rfid, DWORD flags, HANDLE token, LPCWSTR path);
typedef void    (WINAPI *FnCoTaskMemFree)(LPVOID pv);
typedef LONG    (WINAPI *FnCapabilityCheck)(
    HANDLE token, LPCWSTR cap_name, BOOLEAN *has_cap);

static FnCoTaskMemFree g_co_free = NULL;
static FnInvalidateForLibrary g_invalidate_fn = NULL;
static FnQueryStorageAccessForToken g_query_tok_fn = NULL;

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    {0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u}
};
static const GUID kIID_IShellItem = {
    0x43826D1Eu, 0xE718u, 0x42EEu,
    {0xBCu, 0x55u, 0xA1u, 0xE2u, 0x61u, 0xC3u, 0x7Bu, 0xFEu}
};
static const GUID kIID_IShellItem2 = {
    0x7E9FB0D3u, 0x919Fu, 0x4307u,
    {0xABu, 0x2Eu, 0x9Bu, 0x18u, 0x60u, 0x31u, 0x0Cu, 0x93u}
};
static const GuestPropertyKey kPKEY_NamespaceCLSID = {
    {
        0x28636AA6u, 0x953Du, 0x11D2u,
        {0xB5u, 0xD6u, 0x00u, 0xC0u, 0x4Fu, 0xD9u, 0x18u, 0xD0u}
    },
    6u
};
static const GUID kCLSID_LibraryFolder = {
    0xA5A3563Au, 0x5755u, 0x4A6Fu,
    {0x85u, 0x4Eu, 0xAFu, 0xA3u, 0x23u, 0x0Bu, 0x19u, 0x9Fu}
};
static const GUID kCLSID_ShellFSFolder = {
    0xF3364BA0u, 0x65B9u, 0x11CEu,
    {0xA9u, 0xBAu, 0x00u, 0xAAu, 0x00u, 0x4Au, 0xE8u, 0x37u}
};
static const GUID kLocalLow = {
    0xA520A1A4u, 0x1780u, 0x4FF6u,
    {0xBDu, 0x18u, 0x16u, 0x73u, 0x43u, 0xC5u, 0xAFu, 0x16u}
};

static const WCHAR kUserShellFoldersKey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
static const WCHAR kLocalLowValName[] =
    L"{A520A1A4-1780-4FF6-BD18-167343C5AF16}";

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static int pkey_eq(const GuestPropertyKey *a, const GuestPropertyKey *b) {
    return a != NULL && b != NULL
        && guid_eq(&a->fmtid, &b->fmtid)
        && a->pid == b->pid;
}

// ---- Guest IShellItem / IShellItem2 with watched callbacks & refcount ----
typedef struct GuestLibraryItem GuestLibraryItem;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestLibraryItem *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestLibraryItem *);
    ULONG   (WINAPI *Release)(GuestLibraryItem *);
    HRESULT (WINAPI *BindToHandler)(GuestLibraryItem *);
    HRESULT (WINAPI *GetParent)(GuestLibraryItem *);
    HRESULT (WINAPI *GetDisplayName)(GuestLibraryItem *);
    HRESULT (WINAPI *GetAttributes)(GuestLibraryItem *);
    HRESULT (WINAPI *Compare)(GuestLibraryItem *);
    HRESULT (WINAPI *GetPropertyStore)(GuestLibraryItem *);
    HRESULT (WINAPI *GetPropertyStoreWithCreateObject)(GuestLibraryItem *);
    HRESULT (WINAPI *GetPropertyStoreForKeys)(GuestLibraryItem *);
    HRESULT (WINAPI *GetPropertyDescriptionList)(GuestLibraryItem *);
    HRESULT (WINAPI *Update)(GuestLibraryItem *);
    HRESULT (WINAPI *GetProperty)(GuestLibraryItem *);
    HRESULT (WINAPI *GetCLSID)(GuestLibraryItem *, const GuestPropertyKey *, GUID *);
} GuestShellItem2Vtbl;

struct GuestLibraryItem {
    const GuestShellItem2Vtbl *lpVtbl;
    LONG refcount;
    DWORD qi_calls;
    DWORD qi_succeeded;
    DWORD addref_calls;
    DWORD release_calls;
    DWORD get_clsid_calls;
    int saw_iid_si2;
    int saw_pkey_ns;
    int qi_view_ok;
    int qi_free_rejected;
    int clsid_view_ok;
    int clsid_free_rejected;

    HRESULT qi_hr;
    int qi_return_null;
    void *qi_bad_ptr;
    GuestLibraryItem *qi_target;

    GUID clsid;
    HRESULT get_clsid_hr;
    int write_clsid_on_fail;

    int swap_vtbl_on_clsid;
    int free_self_on_clsid;
    SIZE_T aba_realloc_size;

    int recurse_on_qi;
    int recurse_on_clsid;
    DWORD recurse_limit;

    HANDLE reenter_query_tok;
    LPCWSTR reenter_query_path;
    int reenter_query_done;
    HRESULT reenter_query_hr;
    BOOL reenter_query_access;
};

static const GuestShellItem2Vtbl g_gli_alt_vtbl;
static void *g_replacement;

static HRESULT WINAPI gli_qi(GuestLibraryItem *self, const GUID *riid, void **ppv) {
    self->qi_calls++;
    if (riid != NULL && guid_eq(riid, &kIID_IShellItem2)) {
        self->saw_iid_si2 = 1;
    }
    if (riid != NULL && ppv != NULL) {
        HANDLE heap = GetProcessHeap();
        SIZE_T sz_iid = HeapSize(heap, 0u, riid);
        SIZE_T sz_ppv = HeapSize(heap, 0u, ppv);
        if ((sz_iid != (SIZE_T)-1 && sz_iid >= sizeof(GUID)) ||
            (sz_ppv != (SIZE_T)-1 && sz_ppv >= sizeof(void *))) {
            self->qi_view_ok = 1;
        }
        if (!HeapFree(heap, 0u, (void *)(uintptr_t)riid) &&
            !HeapFree(heap, 0u, (void *)(uintptr_t)ppv)) {
            self->qi_free_rejected = 1;
        }
    }

    if (self->recurse_on_qi && g_invalidate_fn != NULL &&
        self->qi_calls < self->recurse_limit) {
        g_invalidate_fn(self);
    }

    if (self->qi_hr < 0) {
        if (ppv != NULL) {
            *ppv = self->qi_bad_ptr;
        }
        return self->qi_hr;
    }
    if (self->qi_return_null) {
        if (ppv != NULL) *ppv = NULL;
        return L539_S_OK;
    }
    if (self->qi_bad_ptr != NULL) {
        if (ppv != NULL) *ppv = self->qi_bad_ptr;
        return L539_S_OK;
    }
    if (riid != NULL && (guid_eq(riid, &kIID_IShellItem2) ||
                         guid_eq(riid, &kIID_IShellItem) ||
                         guid_eq(riid, &kIID_IUnknown))) {
        GuestLibraryItem *target = (self->qi_target != NULL) ? self->qi_target : self;
        target->refcount++;
        self->qi_succeeded++;
        if (ppv != NULL) *ppv = target;
        return L539_S_OK;
    }
    if (ppv != NULL) *ppv = NULL;
    return L539_E_NOINTERFACE;
}

static ULONG WINAPI gli_addref(GuestLibraryItem *self) {
    self->addref_calls++;
    self->refcount++;
    return (ULONG)self->refcount;
}

static ULONG WINAPI gli_release(GuestLibraryItem *self) {
    self->release_calls++;
    self->refcount--;
    return (ULONG)self->refcount;
}

static HRESULT WINAPI gli_stub(GuestLibraryItem *self) {
    (void)self;
    return L539_E_FAIL;
}

static HRESULT WINAPI gli_get_clsid(
    GuestLibraryItem *self,
    const GuestPropertyKey *pkey,
    GUID *pclsid
) {
    self->get_clsid_calls++;
    if (pkey != NULL && pkey_eq(pkey, &kPKEY_NamespaceCLSID)) {
        self->saw_pkey_ns = 1;
    }
    if (pkey != NULL && pclsid != NULL) {
        HANDLE heap = GetProcessHeap();
        SIZE_T sz_pk = HeapSize(heap, 0u, pkey);
        SIZE_T sz_cl = HeapSize(heap, 0u, pclsid);
        if ((sz_pk != (SIZE_T)-1 && sz_pk >= sizeof(GuestPropertyKey)) ||
            (sz_cl != (SIZE_T)-1 && sz_cl >= sizeof(GUID))) {
            self->clsid_view_ok = 1;
        }
        if (!HeapFree(heap, 0u, (void *)(uintptr_t)pkey) &&
            !HeapFree(heap, 0u, (void *)(uintptr_t)pclsid)) {
            self->clsid_free_rejected = 1;
        }
    }

    if (self->recurse_on_clsid && g_invalidate_fn != NULL &&
        self->get_clsid_calls < self->recurse_limit) {
        g_invalidate_fn(self);
    }

    if (self->reenter_query_tok != NULL && self->reenter_query_path != NULL &&
        g_query_tok_fn != NULL) {
        BOOL acc = -1;
        self->reenter_query_hr =
            g_query_tok_fn(self->reenter_query_tok, self->reenter_query_path, &acc);
        self->reenter_query_access = acc;
        self->reenter_query_done = 1;
    }

    if (self->swap_vtbl_on_clsid) {
        self->lpVtbl = &g_gli_alt_vtbl;
    }

    HRESULT hr = self->get_clsid_hr;
    GUID out_clsid = self->clsid;
    int write_on_fail = self->write_clsid_on_fail;
    int do_free = self->free_self_on_clsid;
    SIZE_T aba_size = self->aba_realloc_size;

    if (pclsid != NULL && (hr >= 0 || write_on_fail)) {
        *pclsid = out_clsid;
    }

    if (do_free) {
        HANDLE heap = GetProcessHeap();
        HeapFree(heap, 0u, self);
        if (aba_size != 0u) {
            void *aba = HeapAlloc(heap, 0u, aba_size);
            if (aba != NULL) {
                memset(aba, 0xCC, aba_size);
                g_replacement = aba;
            }
        }
    }

    return hr;
}

static const GuestShellItem2Vtbl g_gli_vtbl = {
    gli_qi, gli_addref, gli_release,
    gli_stub, gli_stub, gli_stub, gli_stub, gli_stub,
    gli_stub, gli_stub, gli_stub, gli_stub, gli_stub, gli_stub,
    gli_get_clsid
};

static const GuestShellItem2Vtbl g_gli_alt_vtbl = {
    gli_qi, gli_addref, gli_release,
    gli_stub, gli_stub, gli_stub, gli_stub, gli_stub,
    gli_stub, gli_stub, gli_stub, gli_stub, gli_stub, gli_stub,
    gli_get_clsid
};

static const GuestShellItem2Vtbl g_gli_null_slot14_vtbl = {
    gli_qi, gli_addref, gli_release,
    gli_stub, gli_stub, gli_stub, gli_stub, gli_stub,
    gli_stub, gli_stub, gli_stub, gli_stub, gli_stub, gli_stub,
    NULL
};

static void init_lib_item(GuestLibraryItem *item, const GUID *clsid) {
    memset(item, 0, sizeof(*item));
    item->lpVtbl = &g_gli_vtbl;
    item->refcount = 1;
    item->qi_hr = L539_S_OK;
    item->get_clsid_hr = L539_S_OK;
    if (clsid != NULL) {
        item->clsid = *clsid;
    }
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
    if (!SetTokenInformation(dup, (TOKEN_INFORMATION_CLASS)L539_TOKEN_INTEGRITY_LEVEL,
                             &tml, (DWORD)sizeof(tml))) {
        CloseHandle(dup);
        return NULL;
    }
    return dup;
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
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole != NULL);
    HMODULE sec = LoadLibraryA("sechost.dll");
    CHECK(sec != NULL);

    g_co_free = (FnCoTaskMemFree)(void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(g_co_free != NULL);

    FnInvalidateForLibrary p_invalidate =
        (FnInvalidateForLibrary)(void *)GetProcAddress(
            ws, "DataAccessCaches_InvalidateForLibrary");
    FnQueryStorageAccessForToken p_query_tok =
        (FnQueryStorageAccessForToken)(void *)GetProcAddress(
            ws, "QueryStorageAccess_FullTrustCaller_ForToken");
    FnSHGetKnownFolderPath p_get_kf =
        (FnSHGetKnownFolderPath)(void *)GetProcAddress(ws, "SHGetKnownFolderPath");
    FnSHSetKnownFolderPath p_set_kf =
        (FnSHSetKnownFolderPath)(void *)GetProcAddress(ws, "SHSetKnownFolderPath");
    FnCapabilityCheck p_cap_check =
        (FnCapabilityCheck)(void *)GetProcAddress(sec, "CapabilityCheck");

    CHECK(p_invalidate != NULL);
    CHECK(p_query_tok != NULL);
    CHECK(p_get_kf != NULL);
    CHECK(p_set_kf != NULL);
    CHECK(p_cap_check != NULL);
    g_invalidate_fn = p_invalidate;
    g_query_tok_fn = p_query_tok;

    HANDLE heap = GetProcessHeap();
    void *no_access = VirtualAlloc(NULL, 0x4000u, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(no_access != NULL);

    // ------------------------------------------------------------------------
    // 1. Pre-initialization gate (ValidatedPathCache::s_pCache == nullptr):
    //    DataAccessCaches_InvalidateForLibrary must return immediately without
    //    invoking QueryInterface or GetCLSID on psi.
    // ------------------------------------------------------------------------
    {
        p_invalidate(NULL);
        p_invalidate(no_access);

        GuestLibraryItem early_lib;
        init_lib_item(&early_lib, &kCLSID_LibraryFolder);
        p_invalidate(&early_lib);
        CHECK(early_lib.qi_calls == 0u);
        CHECK(early_lib.get_clsid_calls == 0u);
        CHECK(early_lib.addref_calls == 0u);
        CHECK(early_lib.release_calls == 0u);
        CHECK(early_lib.refcount == 1);
    }

    // ------------------------------------------------------------------------
    // 2. Low-IL interactive non-packaged token + CapabilityCheck(picturesLibrary)
    //    and saved LocalAppDataLow state. _CheckPathAccessForAppDataLocations
    //    (8e8a9) grants this folder independently of capability checks.
    // ------------------------------------------------------------------------
    HANDLE low_tok = make_il_token(L539_IL_LOW_RID, SecurityImpersonation);
    HANDLE med_tok = make_il_token(L539_IL_MEDIUM_RID, SecurityImpersonation);
    CHECK(low_tok != NULL && med_tok != NULL);

    BOOLEAN has_pic_cap = 1;
    CHECK(p_cap_check(low_tok, L"picturesLibrary", &has_pic_cap) == 0);
    CHECK(has_pic_cap == 0);
    CHECK(p_cap_check(med_tok, L"picturesLibrary", &has_pic_cap) == 0 && has_pic_cap != 0);

    int had_orig_reg = 0;
    DWORD orig_reg_type = 0u;
    BYTE orig_reg_data[1024];
    DWORD orig_reg_cb = (DWORD)sizeof(orig_reg_data);
    {
        HKEY hk = NULL;
        if (RegOpenKeyExW(HKEY_CURRENT_USER, kUserShellFoldersKey, 0u,
                          KEY_QUERY_VALUE, &hk) == ERROR_SUCCESS) {
            if (RegQueryValueExW(hk, kLocalLowValName, NULL,
                                 &orig_reg_type, orig_reg_data, &orig_reg_cb) == ERROR_SUCCESS) {
                had_orig_reg = 1;
            }
            RegCloseKey(hk);
        }
    }

    LPWSTR original = NULL;
    CHECK(p_get_kf(&kLocalLow, 0u, NULL, &original) == L539_S_OK);
    CHECK(original != NULL);

    // Create backed guest directories A, B, and sibling-prefix B_evil under C:\Temp.
    DWORD pid = GetCurrentProcessId();
    CreateDirectoryW(L"C:\\Temp", NULL);

    WCHAR dir_a[256], dir_b[256], dir_b_evil[256];
    WCHAR file_a[300], file_a_sib[300], file_b[300], file_b_sib[300], file_b_evil[300];
    swprintf(dir_a, 256, L"C:\\Temp\\zero_library539_%lu_a", (unsigned long)pid);
    swprintf(dir_b, 256, L"C:\\Temp\\zero_library539_%lu_b", (unsigned long)pid);
    swprintf(dir_b_evil, 256, L"C:\\Temp\\zero_library539_%lu_b_evil", (unsigned long)pid);
    swprintf(file_a, 300, L"%ls\\shot_a.png", dir_a);
    swprintf(file_a_sib, 300, L"%ls\\shot_a_sib.png", dir_a);
    swprintf(file_b, 300, L"%ls\\shot_b.png", dir_b);
    swprintf(file_b_sib, 300, L"%ls\\shot_b_sib.png", dir_b);
    swprintf(file_b_evil, 300, L"%ls\\shot_evil.png", dir_b_evil);

    CreateDirectoryW(dir_a, NULL);
    CreateDirectoryW(dir_b, NULL);
    CreateDirectoryW(dir_b_evil, NULL);
    CHECK(write_small_file(file_a, "A1", 2u));
    CHECK(write_small_file(file_a_sib, "A2", 2u));
    CHECK(write_small_file(file_b, "B1", 2u));
    CHECK(write_small_file(file_b_sib, "B2", 2u));
    CHECK(write_small_file(file_b_evil, "E1", 2u));

    // ------------------------------------------------------------------------
    // 3. Redirect LocalAppDataLow -> A; verify A allowed, B initially denied
    //    (populates DeniedPathCache for exact path file_b).
    // ------------------------------------------------------------------------
    CHECK(p_set_kf(&kLocalLow, 0u, NULL, dir_a) == L539_S_OK);
    {
        LPWSTR cur = NULL;
        CHECK(p_get_kf(&kLocalLow, 0u, NULL, &cur) == L539_S_OK);
        CHECK(cur != NULL && _wcsicmp(cur, dir_a) == 0);
        g_co_free(cur);
    }

    BOOL has_access = -1;
    CHECK(p_query_tok(low_tok, dir_a, &has_access) == L539_S_OK);
    CHECK(has_access == TRUE);

    has_access = -1;
    CHECK(p_query_tok(low_tok, file_a, &has_access) == L539_S_OK);
    CHECK(has_access == TRUE);

    has_access = -1;
    CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK);
    CHECK(has_access == FALSE);

    // Medium-IL token bypasses DeniedPathCache and still has access to file_b.
    has_access = -1;
    CHECK(p_query_tok(med_tok, file_b, &has_access) == L539_S_OK);
    CHECK(has_access == TRUE);

    // ------------------------------------------------------------------------
    // 4. Redirect LocalAppDataLow A -> B:
    //    exact cached denial on file_b persists while uncached sibling file_b_sib
    //    and dir_b are allowed, and prefix-spoofed file_b_evil remains denied.
    // ------------------------------------------------------------------------
    CHECK(p_set_kf(&kLocalLow, 0u, NULL, dir_b) == L539_S_OK);
    {
        LPWSTR cur = NULL;
        CHECK(p_get_kf(&kLocalLow, 0u, NULL, &cur) == L539_S_OK);
        CHECK(cur != NULL && _wcsicmp(cur, dir_b) == 0);
        g_co_free(cur);
    }

    has_access = -1;
    CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK);
    CHECK(has_access == FALSE);

    has_access = -1;
    CHECK(p_query_tok(low_tok, file_b_sib, &has_access) == L539_S_OK);
    CHECK(has_access == TRUE);

    has_access = -1;
    CHECK(p_query_tok(low_tok, dir_b, &has_access) == L539_S_OK);
    CHECK(has_access == TRUE);

    has_access = -1;
    CHECK(p_query_tok(low_tok, file_b_evil, &has_access) == L539_S_OK);
    CHECK(has_access == FALSE);

    // ------------------------------------------------------------------------
    // 5. Non-library, bad-QI, watched-revocation, and reentrant invalidations:
    //    none of these may crash, leak COM refs, or clear the stale file_b denial.
    // ------------------------------------------------------------------------
    {
        // 5a. NULL and unmapped IShellItem* pointers after cache init.
        p_invalidate(NULL);
        p_invalidate(no_access);
        CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK && has_access == FALSE);

        // 5b. Non-library IShellItem2 (CLSID_ShellFSFolder): verifies watched
        //     ProcessView staging, exact IID/PKEY, balanced COM refcount, no clear.
        GuestLibraryItem nonlib;
        init_lib_item(&nonlib, &kCLSID_ShellFSFolder);
        p_invalidate(&nonlib);
        CHECK(nonlib.qi_calls == 1u);
        CHECK(nonlib.saw_iid_si2 == 1);
        CHECK(nonlib.qi_view_ok == 1 && nonlib.qi_free_rejected == 1);
        CHECK(nonlib.get_clsid_calls == 1u);
        CHECK(nonlib.saw_pkey_ns == 1);
        CHECK(nonlib.clsid_view_ok == 1 && nonlib.clsid_free_rejected == 1);
        CHECK(nonlib.release_calls == 1u);
        CHECK(nonlib.refcount == 1);
        CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK && has_access == FALSE);

        // 5c. GetCLSID returns E_FAIL even after writing CLSID_LibraryFolder:
        //     must not clear cache and must still Release IShellItem2.
        GuestLibraryItem fail_clsid;
        init_lib_item(&fail_clsid, &kCLSID_LibraryFolder);
        fail_clsid.get_clsid_hr = L539_E_FAIL;
        fail_clsid.write_clsid_on_fail = 1;
        p_invalidate(&fail_clsid);
        CHECK(fail_clsid.qi_calls == 1u && fail_clsid.get_clsid_calls == 1u);
        CHECK(fail_clsid.release_calls == 1u && fail_clsid.refcount == 1);
        CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK && has_access == FALSE);

        // 5d. Bad QI cases:
        //   - E_NOINTERFACE with *ppv = NULL
        GuestLibraryItem no_qi;
        init_lib_item(&no_qi, &kCLSID_LibraryFolder);
        no_qi.qi_hr = L539_E_NOINTERFACE;
        p_invalidate(&no_qi);
        CHECK(no_qi.qi_calls == 1u && no_qi.get_clsid_calls == 0u);
        CHECK(no_qi.release_calls == 0u && no_qi.refcount == 1);

        //   - S_OK with *ppv = NULL
        GuestLibraryItem null_qi;
        init_lib_item(&null_qi, &kCLSID_LibraryFolder);
        null_qi.qi_return_null = 1;
        p_invalidate(&null_qi);
        CHECK(null_qi.qi_calls == 1u && null_qi.get_clsid_calls == 0u);
        CHECK(null_qi.release_calls == 0u && null_qi.refcount == 1);

        //   - S_OK with *ppv = no_access
        GuestLibraryItem bad_ptr_qi;
        init_lib_item(&bad_ptr_qi, &kCLSID_LibraryFolder);
        bad_ptr_qi.qi_bad_ptr = no_access;
        p_invalidate(&bad_ptr_qi);
        CHECK(bad_ptr_qi.qi_calls == 1u && bad_ptr_qi.get_clsid_calls == 0u);
        CHECK(bad_ptr_qi.refcount == 1);

        //   - E_NOINTERFACE poisoning *ppv = no_access
        GuestLibraryItem poison_qi;
        init_lib_item(&poison_qi, &kCLSID_LibraryFolder);
        poison_qi.qi_hr = L539_E_NOINTERFACE;
        poison_qi.qi_bad_ptr = no_access;
        p_invalidate(&poison_qi);
        CHECK(poison_qi.qi_calls == 1u && poison_qi.get_clsid_calls == 0u);
        CHECK(poison_qi.refcount == 1);

        //   - S_OK returning object whose vtable pointer is PAGE_NOACCESS
        void *bad_vtbl_obj = no_access;
        GuestLibraryItem bad_vtbl_qi;
        init_lib_item(&bad_vtbl_qi, &kCLSID_LibraryFolder);
        bad_vtbl_qi.qi_bad_ptr = &bad_vtbl_obj;
        p_invalidate(&bad_vtbl_qi);
        CHECK(bad_vtbl_qi.qi_calls == 1u && bad_vtbl_qi.get_clsid_calls == 0u);

        //   - S_OK returning object whose slot 14 (GetCLSID) is NULL
        GuestLibraryItem null_slot14_target;
        init_lib_item(&null_slot14_target, &kCLSID_LibraryFolder);
        null_slot14_target.lpVtbl = &g_gli_null_slot14_vtbl;
        GuestLibraryItem null_slot14_qi;
        init_lib_item(&null_slot14_qi, &kCLSID_LibraryFolder);
        null_slot14_qi.qi_bad_ptr = &null_slot14_target;
        p_invalidate(&null_slot14_qi);
        CHECK(null_slot14_qi.qi_calls == 1u && null_slot14_target.get_clsid_calls == 0u);

        //   - S_OK returning object backed by a short 8-slot IShellItem-only heap vtable
        //     (too small for IShellItem2 slot 14)
        void **short_vtbl = (void **)HeapAlloc(heap, 0u, 8u * sizeof(void *));
        CHECK(short_vtbl != NULL);
        memcpy(short_vtbl, &g_gli_vtbl, 8u * sizeof(void *));
        // The short vtable still has a valid Release. Give it a full object.
        GuestLibraryItem short_vtbl_obj;
        init_lib_item(&short_vtbl_obj, &kCLSID_LibraryFolder);
        short_vtbl_obj.lpVtbl = (const GuestShellItem2Vtbl *)short_vtbl;
        GuestLibraryItem short_vtbl_qi;
        init_lib_item(&short_vtbl_qi, &kCLSID_LibraryFolder);
        short_vtbl_qi.qi_bad_ptr = &short_vtbl_obj;
        p_invalidate(&short_vtbl_qi);
        CHECK(short_vtbl_qi.qi_calls == 1u);
        CHECK(short_vtbl_obj.release_calls == 1u && short_vtbl_obj.get_clsid_calls == 0u);
        CHECK(HeapFree(heap, 0u, short_vtbl));

        // 5e. Watched-callback revocation (MethodWatch / GuardedCom):
        //   - Heap-allocated IShellItem2 frees itself (+ ABA poison) in GetCLSID
        GuestLibraryItem *self_free =
            (GuestLibraryItem *)HeapAlloc(heap, 0u, sizeof(GuestLibraryItem));
        CHECK(self_free != NULL);
        init_lib_item(self_free, &kCLSID_LibraryFolder);
        self_free->free_self_on_clsid = 1;
        self_free->aba_realloc_size = sizeof(GuestLibraryItem);
        p_invalidate(self_free);
        CHECK(g_replacement != NULL);
        CHECK(HeapFree(heap, 0u, g_replacement));
        g_replacement = NULL;

        //   - GetCLSID mutates lpVtbl -> GuardedCom detects swap and skips Release
        GuestLibraryItem swap_item;
        init_lib_item(&swap_item, &kCLSID_LibraryFolder);
        swap_item.swap_vtbl_on_clsid = 1;
        p_invalidate(&swap_item);
        CHECK(swap_item.get_clsid_calls == 1u);
        CHECK(swap_item.release_calls == 0u);

        // 5f. Reentrancy checks:
        //   - Recursive DataAccessCaches_InvalidateForLibrary inside QueryInterface
        GuestLibraryItem rec_qi;
        init_lib_item(&rec_qi, &kCLSID_ShellFSFolder);
        rec_qi.qi_hr = L539_E_NOINTERFACE;
        rec_qi.recurse_on_qi = 1;
        rec_qi.recurse_limit = 32u;
        p_invalidate(&rec_qi);
        CHECK(rec_qi.qi_calls >= 1u && rec_qi.qi_calls < 32u);
        CHECK(rec_qi.get_clsid_calls == 0u && rec_qi.release_calls == 0u);
        CHECK(rec_qi.refcount == 1);

        //   - Recursive DataAccessCaches_InvalidateForLibrary inside GetCLSID
        GuestLibraryItem rec_clsid;
        init_lib_item(&rec_clsid, &kCLSID_ShellFSFolder);
        rec_clsid.recurse_on_clsid = 1;
        rec_clsid.recurse_limit = 32u;
        p_invalidate(&rec_clsid);
        CHECK(rec_clsid.get_clsid_calls >= 1u && rec_clsid.get_clsid_calls < 32u);
        CHECK(rec_clsid.release_calls == rec_clsid.qi_succeeded);
        CHECK(rec_clsid.refcount == 1);

        //   - Cross-API reentrancy: QueryStorageAccess_FullTrustCaller_ForToken
        //     inside GetCLSID must not deadlock (cache lock not held during COM).
        GuestLibraryItem xre_item;
        init_lib_item(&xre_item, &kCLSID_ShellFSFolder);
        xre_item.reenter_query_tok = low_tok;
        xre_item.reenter_query_path = file_b;
        p_invalidate(&xre_item);
        CHECK(xre_item.get_clsid_calls == 1u);
        CHECK(xre_item.reenter_query_done == 1);
        CHECK(xre_item.reenter_query_hr == L539_S_OK);
        CHECK(xre_item.reenter_query_access == FALSE);
        CHECK(xre_item.release_calls == 1u && xre_item.refcount == 1);

        // Stale file_b denial must STILL persist after all non-library / bad calls.
        has_access = -1;
        CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK);
        CHECK(has_access == FALSE);
    }

    // ------------------------------------------------------------------------
    // 6. Valid library invalidation with tear-off IShellItem2:
    //    verifies GetCLSID & Release target the QI'd IShellItem2 (not input psi),
    //    COM refcounts balance cleanly, and stale B denial turns allowed.
    // ------------------------------------------------------------------------
    {
        GuestLibraryItem lib_shell;
        GuestLibraryItem lib_si2;
        init_lib_item(&lib_shell, &kCLSID_ShellFSFolder);
        init_lib_item(&lib_si2, &kCLSID_LibraryFolder);
        lib_si2.refcount = 0;
        lib_shell.qi_target = &lib_si2;

        p_invalidate(&lib_shell);
        CHECK(lib_shell.qi_calls == 1u && lib_shell.saw_iid_si2 == 1);
        CHECK(lib_shell.get_clsid_calls == 0u);
        CHECK(lib_shell.release_calls == 0u && lib_shell.refcount == 1);
        CHECK(lib_si2.get_clsid_calls == 1u && lib_si2.saw_pkey_ns == 1);
        CHECK(lib_si2.clsid_view_ok == 1 && lib_si2.clsid_free_rejected == 1);
        CHECK(lib_si2.release_calls == 1u && lib_si2.refcount == 0);

        // Stale B denial now turns allowed!
        has_access = -1;
        CHECK(p_query_tok(low_tok, file_b, &has_access) == L539_S_OK);
        CHECK(has_access == TRUE);

        // Old folder A path is now denied (and cached in DeniedPathCache).
        has_access = -1;
        CHECK(p_query_tok(low_tok, file_a, &has_access) == L539_S_OK);
        CHECK(has_access == FALSE);
    }

    // ------------------------------------------------------------------------
    // 7. Second round-trip (B -> A) confirms cache remains active after ClearAll
    //    and self-returning library IShellItem2 balances refcount 1 -> 2 -> 1.
    // ------------------------------------------------------------------------
    {
        CHECK(p_set_kf(&kLocalLow, 0u, NULL, dir_a) == L539_S_OK);

        has_access = -1;
        CHECK(p_query_tok(low_tok, file_a, &has_access) == L539_S_OK);
        CHECK(has_access == FALSE);

        has_access = -1;
        CHECK(p_query_tok(low_tok, file_a_sib, &has_access) == L539_S_OK);
        CHECK(has_access == TRUE);

        GuestLibraryItem lib_self;
        init_lib_item(&lib_self, &kCLSID_LibraryFolder);
        p_invalidate(&lib_self);
        CHECK(lib_self.qi_calls == 1u && lib_self.get_clsid_calls == 1u);
        CHECK(lib_self.release_calls == 1u && lib_self.refcount == 1);

        has_access = -1;
        CHECK(p_query_tok(low_tok, file_a, &has_access) == L539_S_OK);
        CHECK(has_access == TRUE);
    }

    // ------------------------------------------------------------------------
    // 8. Restore LocalAppDataLow setting and clean up.
    // ------------------------------------------------------------------------
    {
        HKEY hk = NULL;
        CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, kUserShellFoldersKey, 0u, NULL, 0u,
                              KEY_SET_VALUE | KEY_QUERY_VALUE, NULL, &hk, NULL) == ERROR_SUCCESS);
        LONG rrc;
        if (had_orig_reg) {
            rrc = RegSetValueExW(hk, kLocalLowValName, 0u, orig_reg_type,
                                 orig_reg_data, orig_reg_cb);
        } else {
            rrc = RegDeleteValueW(hk, kLocalLowValName);
            if (rrc == ERROR_FILE_NOT_FOUND) rrc = ERROR_SUCCESS;
        }
        RegCloseKey(hk);
        CHECK(rrc == ERROR_SUCCESS);

        LPWSTR restored = NULL;
        CHECK(p_get_kf(&kLocalLow, 0u, NULL, &restored) == L539_S_OK);
        CHECK(restored != NULL && _wcsicmp(restored, original) == 0);
        g_co_free(restored);

        GuestLibraryItem cleanup_lib;
        init_lib_item(&cleanup_lib, &kCLSID_LibraryFolder);
        p_invalidate(&cleanup_lib);
        CHECK(cleanup_lib.refcount == 1);
    }

    g_co_free(original);
    DeleteFileW(file_a);
    DeleteFileW(file_a_sib);
    DeleteFileW(file_b);
    DeleteFileW(file_b_sib);
    DeleteFileW(file_b_evil);
    RemoveDirectoryW(dir_a);
    RemoveDirectoryW(dir_b);
    RemoveDirectoryW(dir_b_evil);

    CloseHandle(low_tok);
    CloseHandle(med_tok);
    CHECK(VirtualFree(no_access, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(sec));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_library539");
    return 0;
}
