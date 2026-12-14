// Dynamic Win64 guest checks for windows.storage.dll historical known-folder,
// settings-provider, recent-docs, invoke-policy, and shell ordinal exports:
// - SHPrepareKnownFoldersCommon (Win11 #508, RVA 0x4b2e60)
// - SHPrepareKnownFoldersUser (Win11 #509, RVA 0x4b2e70)
// - GatherProviderSettings (Wine #7, Win11 #14, RVA 0x4b1c40)
// - ApplyProviderSettings (Win11 #5, RVA 0x4b1580)
// - _CleanRecentDocs (Win11 #625, RVA 0x506050)
// - _PredictReasonableImpact (Win11 #626, RVA 0x28e580)
// - #824 SHGetFolderTypeFromCanonicalName (RVA 0x2a1830)
// - #862 SHCompareIDsFull (RVA 0x12d0d0)
// - #866 SHExtCoCreateInstance (RVA 0x97840)
// - #887 SHExtCoCreateInstanceCheckCategory (RVA 0x597ad0)
// - #914 CreateSortColumnArrayFromListDesc (RVA 0x1cd9c0)
// - #1003 SHChangeNotifyAutoplayDrive (RVA 0x55e350)
// ABI verified read-only against retail x64 windows.storage.dll + Windows.Storage.pdb.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define GUARD_STRIDE 0x4000u
#define WM_SCN_AUTOPLAY_DRIVE 0x0408u
#define REGCLS_MULTIPLEUSE_VAL 1u
#define CLSCTX_INPROC_SERVER_VAL 1u
#define HR_REGDB_E_CLASSNOTREG ((HRESULT)0x80040154L)
#define HR_CLASS_E_CLASSNOTAVAILABLE ((HRESULT)0x80040111L)
#define HR_E_ACCESSDENIED ((HRESULT)0x80070005L)

typedef void (WINAPI *pfn_prepare_kf)(void);
typedef HRESULT (WINAPI *pfn_gather_provider)(
    LPCWSTR pszProviderName, void *pUserSid, DWORD cbIn, BYTE *pbIn,
    DWORD *pdwVersion, DWORD *pcbOut, BYTE **ppbOut);
typedef HRESULT (WINAPI *pfn_apply_provider)(
    LPCWSTR pszProviderName, void *pUserSid, DWORD dwVersion, DWORD cbData, BYTE *pbData);
typedef HRESULT (WINAPI *pfn_clean_recent_docs)(void);
typedef BOOL (WINAPI *pfn_predict_reasonable_impact)(UINT cItems, int nInvokeType, BOOL fForce);
typedef HRESULT (WINAPI *pfn_get_folder_type_from_canonical)(LPCWSTR pszCanonicalName, GUID *pftid);
typedef HRESULT (WINAPI *pfn_compare_ids_full)(
    LPARAM lParam, const void *pidl1, const void *pidl2, int *piOrder);
typedef HRESULT (WINAPI *pfn_ext_co_create)(
    const GUID *rclsid, void *punkOuter, DWORD dwClsContext, DWORD dwFlags,
    const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *pfn_ext_co_create_cat)(
    const GUID *rclsid, const GUID *rcatid, void *punkOuter, DWORD dwClsContext,
    DWORD dwFlags, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *pfn_create_sort_from_ld)(void *pld, void **ppsca);
typedef HRESULT (WINAPI *pfn_autoplay_drive)(LPCWSTR pszPath);
typedef uintptr_t *(WINAPI *pfn_global_hwnd_scn)(void);

typedef BOOL (WINAPI *pfn_convert_str_sid_w)(LPCWSTR, void **);
typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_reg_query_w)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_val_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

typedef HRESULT (WINAPI *pfn_sh_set_known_folder_path)(const GUID *, DWORD, HANDLE, LPCWSTR);
typedef HRESULT (WINAPI *pfn_sh_parse_display_name)(LPCWSTR, void *, void **, ULONG, ULONG *);
typedef void (WINAPI *pfn_il_free)(void *);

typedef HRESULT (WINAPI *pfn_co_register_class_object)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class_object)(DWORD);

typedef ULONG (WINAPI *pfn_com_release)(void *);

typedef struct {
    GUID fmtid;
    DWORD pid;
} propkey_t;

typedef struct {
    propkey_t propkey;
    int direction;
} sortcolumn_t;

typedef HRESULT (WINAPI *pfn_sca_get_count)(void *, UINT *);
typedef HRESULT (WINAPI *pfn_sca_get_at)(void *, UINT, sortcolumn_t *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_clsid_auto_dest_list = {
    0xF0AE1542u, 0xF497u, 0x484Bu, {0xA1, 0x75, 0xA2, 0x0D, 0xB0, 0x91, 0x44, 0xBA}};
static const GUID k_iid_auto_dest_list = {
    0xE9C5EF8Du, 0xFD41u, 0x4F72u, {0xBA, 0x87, 0xEB, 0x03, 0xBA, 0xD5, 0x81, 0x7C}};
static const GUID k_folderid_recent = {
    0xAE50C081u, 0xEBD2u, 0x438Au, {0x86, 0x55, 0x8A, 0x09, 0x2E, 0x34, 0x98, 0x7A}};
static const GUID k_foldertype_invalid = {
    0x57807898u, 0x8C4Fu, 0x4462u, {0xBB, 0x63, 0x71, 0x04, 0x23, 0x80, 0xB1, 0x09}};
static const GUID k_foldertype_music = {
    0x94D6DDCCu, 0x4A68u, 0x4175u, {0xA3, 0x74, 0xBD, 0x58, 0x4A, 0x51, 0x0B, 0x78}};
static const GUID k_test_catid = {
    0x11011011u, 0x2222u, 0x3333u, {0x44, 0x44, 0x55, 0x55, 0x66, 0x66, 0x77, 0x77}};
static const GUID k_pkey_fmt_a = {
    0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}};
static const GUID k_pkey_fmt_b = {
    0x28636AA6u, 0x953Du, 0x11D2u, {0xB5, 0xD6, 0x00, 0xC0, 0x4F, 0xD9, 0x18, 0xD0}};

static BOOL guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static ULONG com_release(void *obj) {
    void **vtbl = *(void ***)obj;
    return ((pfn_com_release)vtbl[2])(obj);
}

static BOOL ends_with_ci_w(const WCHAR *str, const WCHAR *suffix) {
    size_t sl = wcslen(str);
    size_t fl = wcslen(suffix);
    if (sl < fl) {
        return FALSE;
    }
    return _wcsicmp(str + (sl - fl), suffix) == 0;
}

static pfn_reg_open_w g_reg_open;
static pfn_reg_query_w g_reg_query;
static pfn_reg_close g_reg_close;

static BOOL query_reg_sz(HKEY hive, LPCWSTR subkey, LPCWSTR name, WCHAR *out, DWORD out_cch) {
    HKEY hk = NULL;
    if (g_reg_open(hive, subkey, 0, KEY_READ, &hk) != ERROR_SUCCESS) {
        return FALSE;
    }
    DWORD ty = 0;
    DWORD cb = out_cch * (DWORD)sizeof(WCHAR);
    LONG rc = g_reg_query(hk, name, NULL, &ty, (LPBYTE)out, &cb);
    g_reg_close(hk);
    if (rc != ERROR_SUCCESS || ty != REG_SZ) {
        return FALSE;
    }
    out[out_cch - 1] = 0;
    return TRUE;
}

// ---------------------------------------------------------------------------
// Guest COM mock: IAutomaticDestinationList + IClassFactory
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    LONG init_calls;
    LONG clear_calls;
    BOOL init_args_ok;
} mock_dest_list_t;

static HRESULT WINAPI mdl_qi(void *self, const GUID *riid, void **ppv) {
    mock_dest_list_t *m = (mock_dest_list_t *)self;
    if (!ppv) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_auto_dest_list)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mdl_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_dest_list_t *)self)->refs);
}

static ULONG WINAPI mdl_release(void *self) {
    return (ULONG)InterlockedDecrement(&((mock_dest_list_t *)self)->refs);
}

static HRESULT WINAPI mdl_initialize(
    void *self, LPCWSTR app_id, LPCWSTR proc_name, LPCWSTR dest_file) {
    mock_dest_list_t *m = (mock_dest_list_t *)self;
    (void)proc_name;
    InterlockedIncrement(&m->init_calls);
    if (app_id && dest_file
        && wcscmp(app_id, L"Microsoft.Windows.Explorer_RecentFiles") == 0
        && ends_with_ci_w(dest_file, L"\\AutomaticDestinations\\5f7b5f1e01b83767.automaticDestinations-ms")) {
        m->init_args_ok = TRUE;
        return S_OK;
    }
    return E_INVALIDARG;
}

static HRESULT WINAPI mdl_unused(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static HRESULT WINAPI mdl_clear_list(void *self, DWORD flags) {
    mock_dest_list_t *m = (mock_dest_list_t *)self;
    if (flags != 0) {
        return E_INVALIDARG;
    }
    InterlockedIncrement(&m->clear_calls);
    return S_OK;
}

static void *g_mdl_vtbl[14] = {
    (void *)mdl_qi,
    (void *)mdl_addref,
    (void *)mdl_release,
    (void *)mdl_initialize,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_unused,
    (void *)mdl_clear_list,
};

typedef struct {
    void **vtbl;
    LONG refs;
    mock_dest_list_t *target;
} mock_factory_t;

static HRESULT WINAPI mcf_qi(void *self, const GUID *riid, void **ppv) {
    mock_factory_t *m = (mock_factory_t *)self;
    if (!ppv) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mcf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_factory_t *)self)->refs);
}

static ULONG WINAPI mcf_release(void *self) {
    return (ULONG)InterlockedDecrement(&((mock_factory_t *)self)->refs);
}

static HRESULT WINAPI mcf_create(void *self, void *outer, const GUID *riid, void **ppv) {
    mock_factory_t *m = (mock_factory_t *)self;
    (void)outer;
    return mdl_qi(m->target, riid, ppv);
}

static HRESULT WINAPI mcf_lock(void *self, BOOL lock) {
    (void)self;
    (void)lock;
    return S_OK;
}

static void *g_mcf_vtbl[5] = {
    (void *)mcf_qi,
    (void *)mcf_addref,
    (void *)mcf_release,
    (void *)mcf_create,
    (void *)mcf_lock,
};

// ---------------------------------------------------------------------------
// Guest COM mock: IListDescription for #914 CreateSortColumnArrayFromListDesc
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
} mock_list_desc_t;

static HRESULT WINAPI mld_qi(void *self, const GUID *riid, void **ppv) {
    mock_list_desc_t *m = (mock_list_desc_t *)self;
    if (!ppv) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&m->refs);
        *ppv = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mld_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_list_desc_t *)self)->refs);
}

static ULONG WINAPI mld_release(void *self) {
    return (ULONG)InterlockedDecrement(&((mock_list_desc_t *)self)->refs);
}

static HRESULT WINAPI mld_unused(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static HRESULT WINAPI mld_get_sort_col(void *self, UINT idx, propkey_t *pkey, int *dir) {
    (void)self;
    if (!pkey || !dir) {
        return E_POINTER;
    }
    if (idx == 0) {
        pkey->fmtid = k_pkey_fmt_a;
        pkey->pid = 10;
        *dir = 1;
        return S_OK;
    }
    if (idx == 1) {
        pkey->fmtid = k_pkey_fmt_b;
        pkey->pid = 4;
        *dir = -1;
        return S_OK;
    }
    return E_FAIL;
}

static void *g_mld_vtbl[8] = {
    (void *)mld_qi,
    (void *)mld_addref,
    (void *)mld_release,
    (void *)mld_unused,
    (void *)mld_unused,
    (void *)mld_unused,
    (void *)mld_unused,
    (void *)mld_get_sort_col,
};

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh = LoadLibraryW(L"shell32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ws && sh && adv && ole);

    pfn_prepare_kf p_prep_common =
        (pfn_prepare_kf)GetProcAddress(ws, "SHPrepareKnownFoldersCommon");
    pfn_prepare_kf p_prep_user =
        (pfn_prepare_kf)GetProcAddress(ws, "SHPrepareKnownFoldersUser");
    pfn_gather_provider p_gather_named =
        (pfn_gather_provider)GetProcAddress(ws, "GatherProviderSettings");
    pfn_gather_provider p_gather_ord7 =
        (pfn_gather_provider)GetProcAddress(ws, MAKEINTRESOURCEA(7));
    pfn_apply_provider p_apply =
        (pfn_apply_provider)GetProcAddress(ws, "ApplyProviderSettings");
    pfn_clean_recent_docs p_clean_recent =
        (pfn_clean_recent_docs)GetProcAddress(ws, "_CleanRecentDocs");
    pfn_predict_reasonable_impact p_predict =
        (pfn_predict_reasonable_impact)GetProcAddress(ws, "_PredictReasonableImpact");
    pfn_get_folder_type_from_canonical p_ft_from_canon =
        (pfn_get_folder_type_from_canonical)GetProcAddress(ws, MAKEINTRESOURCEA(824));
    pfn_compare_ids_full p_cmp_ids_full =
        (pfn_compare_ids_full)GetProcAddress(ws, MAKEINTRESOURCEA(862));
    pfn_ext_co_create p_ext_cocreate =
        (pfn_ext_co_create)GetProcAddress(ws, MAKEINTRESOURCEA(866));
    pfn_ext_co_create_cat p_ext_cocreate_cat =
        (pfn_ext_co_create_cat)GetProcAddress(ws, MAKEINTRESOURCEA(887));
    pfn_create_sort_from_ld p_sort_from_ld =
        (pfn_create_sort_from_ld)GetProcAddress(ws, MAKEINTRESOURCEA(914));
    pfn_autoplay_drive p_autoplay =
        (pfn_autoplay_drive)GetProcAddress(ws, MAKEINTRESOURCEA(1003));
    pfn_global_hwnd_scn p_hwnd_scn =
        (pfn_global_hwnd_scn)GetProcAddress(ws, "Global_WindowsStorage_hwndSCN");

    CHECK(p_prep_common && p_prep_user);
    CHECK(p_gather_named && p_gather_ord7 && p_gather_named == p_gather_ord7);
    CHECK(p_apply && p_clean_recent && p_predict);
    CHECK(p_ft_from_canon && p_cmp_ids_full && p_ext_cocreate && p_ext_cocreate_cat);
    CHECK(p_sort_from_ld && p_autoplay && p_hwnd_scn);

    pfn_convert_str_sid_w p_str_to_sid =
        (pfn_convert_str_sid_w)GetProcAddress(adv, "ConvertStringSidToSidW");
    pfn_reg_create_w p_reg_create =
        (pfn_reg_create_w)GetProcAddress(adv, "RegCreateKeyExW");
    g_reg_open = (pfn_reg_open_w)GetProcAddress(adv, "RegOpenKeyExW");
    g_reg_query = (pfn_reg_query_w)GetProcAddress(adv, "RegQueryValueExW");
    pfn_reg_set_w p_reg_set = (pfn_reg_set_w)GetProcAddress(adv, "RegSetValueExW");
    pfn_reg_del_val_w p_reg_del_val =
        (pfn_reg_del_val_w)GetProcAddress(adv, "RegDeleteValueW");
    pfn_reg_del_tree_w p_reg_del_tree =
        (pfn_reg_del_tree_w)GetProcAddress(adv, "RegDeleteTreeW");
    g_reg_close = (pfn_reg_close)GetProcAddress(adv, "RegCloseKey");
    CHECK(p_str_to_sid && p_reg_create && g_reg_open && g_reg_query
        && p_reg_set && p_reg_del_val && p_reg_del_tree && g_reg_close);

    pfn_sh_set_known_folder_path p_set_kf =
        (pfn_sh_set_known_folder_path)GetProcAddress(ws, "SHSetKnownFolderPath");
    pfn_sh_parse_display_name p_parse_dn =
        (pfn_sh_parse_display_name)GetProcAddress(sh, "SHParseDisplayName");
    pfn_il_free p_il_free = (pfn_il_free)GetProcAddress(sh, "ILFree");
    CHECK(p_set_kf && p_parse_dn && p_il_free);

    pfn_co_register_class_object p_co_reg =
        (pfn_co_register_class_object)GetProcAddress(ole, "CoRegisterClassObject");
    pfn_co_revoke_class_object p_co_revoke =
        (pfn_co_revoke_class_object)GetProcAddress(ole, "CoRevokeClassObject");
    CHECK(p_co_reg && p_co_revoke);

    // Allocate 2-page guarded region with 0x4000 stride.
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(region != NULL);
    BYTE *guard = region + GUARD_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    // Seed a non-NUL UTF-16 unit before the guard boundary so wide-string probes
    // genuinely straddle into the NOACCESS page instead of stopping at a zeroed NUL.
    {
        WCHAR ch = L'A';
        memcpy(guard - sizeof(WCHAR), &ch, sizeof(WCHAR));
    }

    // -----------------------------------------------------------------------
    // 1 & 2. SHPrepareKnownFoldersCommon / SHPrepareKnownFoldersUser
    // -----------------------------------------------------------------------
    {
        static const WCHAR k_sf[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders";
        static const WCHAR k_exp[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer";
        HKEY hk = NULL;
        if (g_reg_open(HKEY_LOCAL_MACHINE, k_sf, 0, KEY_WRITE, &hk) == ERROR_SUCCESS) {
            p_reg_del_val(hk, L"Common AppData");
            p_reg_del_val(hk, L"Common Desktop");
            g_reg_close(hk);
        }
        if (g_reg_open(HKEY_CURRENT_USER, k_sf, 0, KEY_WRITE, &hk) == ERROR_SUCCESS) {
            p_reg_del_val(hk, L"Desktop");
            p_reg_del_val(hk, L"Fonts");
            g_reg_close(hk);
        }

        p_prep_common();
        WCHAR buf[MAX_PATH];
        CHECK(query_reg_sz(HKEY_LOCAL_MACHINE, k_sf, L"Common AppData", buf, MAX_PATH));
        CHECK(_wcsicmp(buf, L"C:\\ProgramData") == 0);
        CHECK(query_reg_sz(HKEY_LOCAL_MACHINE, k_sf, L"Common Desktop", buf, MAX_PATH));
        CHECK(_wcsicmp(buf, L"C:\\users\\Public\\Desktop") == 0);

        p_prep_user();
        CHECK(query_reg_sz(HKEY_CURRENT_USER, k_sf, L"Desktop", buf, MAX_PATH));
        CHECK(ends_with_ci_w(buf, L"\\Desktop"));
        CHECK(query_reg_sz(HKEY_CURRENT_USER, k_sf, L"Fonts", buf, MAX_PATH));
        CHECK(_wcsicmp(buf, L"C:\\Windows\\Fonts") == 0);
        CHECK(!query_reg_sz(
            HKEY_CURRENT_USER, k_sf, L"{374DE290-123F-4565-9164-39C4925E467B}", buf, MAX_PATH));

        CHECK(g_reg_open(HKEY_CURRENT_USER, k_exp, 0, KEY_READ, &hk) == ERROR_SUCCESS);
        DWORD ty = 0, mig = 0, cb = sizeof(mig);
        CHECK(g_reg_query(hk, L"LocalKnownFoldersMigrated", NULL, &ty, (LPBYTE)&mig, &cb)
            == ERROR_SUCCESS);
        g_reg_close(hk);
        CHECK(ty == REG_DWORD && mig == 1u);
    }

    // -----------------------------------------------------------------------
    // 3 & 4. GatherProviderSettings (#7) / ApplyProviderSettings
    // -----------------------------------------------------------------------
    {
        static const WCHAR k_prov[] = L"KnownFoldersSettingsProvider";
        static const WCHAR k_sid_str[] = L"S-1-5-21-111111111-222222222-333333333-1110";
        static const WCHAR k_usf[] =
            L"S-1-5-21-111111111-222222222-333333333-1110\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
        static const WCHAR k_val_name[] = L"ZeroSCache110Val";
        static const WCHAR k_val_data[] = L"C:\\Temp\\ZeroSCache110Docs";

        void *sid = NULL;
        CHECK(p_str_to_sid(k_sid_str, &sid) && sid != NULL);

        HKEY h_usf = NULL;
        CHECK(p_reg_create(
            HKEY_USERS, k_usf, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_usf, NULL) == ERROR_SUCCESS);
        CHECK(p_reg_set(
            h_usf, k_val_name, 0, REG_SZ, (const BYTE *)k_val_data, (DWORD)sizeof(k_val_data))
            == ERROR_SUCCESS);
        g_reg_close(h_usf);

        DWORD ver = 0xDEADu, cb = 0xDEADu;
        BYTE *pb = (BYTE *)(uintptr_t)1u;
        CHECK(p_gather_named(L"BadProvider", sid, 0, NULL, &ver, &cb, &pb) == E_NOINTERFACE);
        CHECK(p_gather_named(k_prov, NULL, 0, NULL, &ver, &cb, &pb) == E_INVALIDARG);
        CHECK(p_gather_named(k_prov, sid, 0, NULL, NULL, &cb, &pb) == E_POINTER);
        CHECK(p_gather_named(k_prov, sid, 0, NULL, (DWORD *)(guard - 2), &cb, &pb) == E_POINTER);
        CHECK(p_gather_named((LPCWSTR)(guard - 2), sid, 0, NULL, &ver, &cb, &pb) == E_INVALIDARG);
        CHECK(p_gather_named(k_prov, guard - 4, 0, NULL, &ver, &cb, &pb) == E_POINTER);

        // Positive Gather via ordinal #7 with unaligned output slots.
        BYTE unaligned_out[32];
        memset(unaligned_out, 0xCC, sizeof(unaligned_out));
        DWORD *u_ver = (DWORD *)(unaligned_out + 1);
        DWORD *u_cb = (DWORD *)(unaligned_out + 7);
        BYTE **u_pb = (BYTE **)(unaligned_out + 13);
        CHECK(p_gather_ord7(k_prov, sid, 0, NULL, u_ver, u_cb, u_pb) == S_OK);
        memcpy(&ver, u_ver, sizeof(ver));
        memcpy(&cb, u_cb, sizeof(cb));
        memcpy(&pb, u_pb, sizeof(pb));
        CHECK(ver == 1u && cb > 0x5Au && pb != NULL);
        uint64_t block_count = 0;
        memcpy(&block_count, pb, sizeof(block_count));
        CHECK(block_count == 1u);

        // Delete value and prove it is gone.
        CHECK(g_reg_open(HKEY_USERS, k_usf, 0, KEY_WRITE, &h_usf) == ERROR_SUCCESS);
        CHECK(p_reg_del_val(h_usf, k_val_name) == ERROR_SUCCESS);
        g_reg_close(h_usf);
        WCHAR check_buf[MAX_PATH];
        CHECK(!query_reg_sz(HKEY_USERS, k_usf, k_val_name, check_buf, MAX_PATH));

        // Negative Apply checks (bad provider, version != 1, truncated, guard page).
        CHECK(p_apply(L"BadProvider", sid, 1u, cb, pb) == E_NOINTERFACE);
        CHECK(p_apply(k_prov, sid, 2u, cb, pb) == E_NOTIMPL);
        CHECK(p_apply(k_prov, sid, 1u, 4u, pb) == E_INVALIDARG);
        CHECK(p_apply(k_prov, sid, 1u, cb, NULL) == E_INVALIDARG);
        CHECK(p_apply(k_prov, sid, 1u, 16u, pb) == E_INVALIDARG);
        CHECK(p_apply(k_prov, sid, 1u, cb, guard - 4) == E_POINTER);

        // Positive Apply from unaligned heap copy restores the value.
        BYTE *unaligned_blob = (BYTE *)malloc((size_t)cb + 3u);
        CHECK(unaligned_blob != NULL);
        memcpy(unaligned_blob + 1, pb, cb);
        CHECK(p_apply(k_prov, sid, 1u, cb, unaligned_blob + 1) == S_OK);
        free(unaligned_blob);

        CHECK(query_reg_sz(HKEY_USERS, k_usf, k_val_name, check_buf, MAX_PATH));
        CHECK(wcscmp(check_buf, k_val_data) == 0);

        CHECK(LocalFree(pb) == NULL);
        CHECK(LocalFree(sid) == NULL);
        p_reg_del_tree(HKEY_USERS, k_sid_str);
    }

    // -----------------------------------------------------------------------
    // 5. _PredictReasonableImpact
    // -----------------------------------------------------------------------
    {
        static const WCHAR k_exp[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer";
        HKEY hk = NULL;
        CHECK(p_reg_create(
            HKEY_CURRENT_USER, k_exp, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL)
            == ERROR_SUCCESS);
        p_reg_del_val(hk, L"MultipleInvokePromptMinimum");
        p_reg_del_val(hk, L"LegacyPlayerInvokeLimit");

        CHECK(p_predict(9999u, 2, TRUE) == TRUE);
        CHECK(p_predict(15u, 1, FALSE) == TRUE);
        CHECK(p_predict(16u, 1, FALSE) == FALSE);
        CHECK(p_predict(100u, 2, FALSE) == TRUE);
        CHECK(p_predict(101u, 2, FALSE) == FALSE);

        DWORD custom_limit = 3u;
        CHECK(p_reg_set(
            hk, L"MultipleInvokePromptMinimum", 0, REG_DWORD,
            (const BYTE *)&custom_limit, sizeof(custom_limit)) == ERROR_SUCCESS);
        CHECK(p_predict(3u, 1, FALSE) == TRUE);
        CHECK(p_predict(4u, 1, FALSE) == FALSE);

        p_reg_del_val(hk, L"MultipleInvokePromptMinimum");
        g_reg_close(hk);
    }

    // -----------------------------------------------------------------------
    // 6, 9, 10. _CleanRecentDocs, #866 SHExtCoCreateInstance,
    //           #887 SHExtCoCreateInstanceCheckCategory
    // -----------------------------------------------------------------------
    {
        static const WCHAR k_recent_dir[] = L"C:\\Temp\\ZeroSCache110Recent";
        static const WCHAR k_lnk1[] = L"C:\\Temp\\ZeroSCache110Recent\\probe1.lnk";
        static const WCHAR k_lnk2[] = L"C:\\Temp\\ZeroSCache110Recent\\probe2.lnk";
        static const WCHAR k_auto_dir[] =
            L"C:\\Temp\\ZeroSCache110Recent\\AutomaticDestinations";
        static const WCHAR k_rec_key[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\RecentDocs";
        static const WCHAR k_usf_key[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
        static const WCHAR k_blk_key[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked";
        static const WCHAR k_clsid_str[] = L"{F0AE1542-F497-484B-A175-A20DB09144BA}";
        static const WCHAR k_cat_key[] =
            L"CLSID\\{F0AE1542-F497-484B-A175-A20DB09144BA}\\Implemented Categories\\{11011011-2222-3333-4444-555566667777}";
        static const WCHAR k_clsid_root[] =
            L"CLSID\\{F0AE1542-F497-484B-A175-A20DB09144BA}";

        CreateDirectoryW(L"C:\\Temp", NULL);
        CreateDirectoryW(k_recent_dir, NULL);
        HANDLE hf = CreateFileW(
            k_lnk1, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        DWORD wr = 0;
        CHECK(WriteFile(hf, "lnk", 3, &wr, NULL));
        CloseHandle(hf);

        CHECK(p_set_kf(&k_folderid_recent, 0x2000u, NULL, k_recent_dir) == S_OK);

        // Without CLSID_AutomaticDestinationList registered, _CleanRecentDocs returns REGDB_E_CLASSNOTREG.
        CHECK(p_clean_recent() == HR_REGDB_E_CLASSNOTREG);
        CHECK(GetFileAttributesW(k_lnk1) == INVALID_FILE_ATTRIBUTES);

        mock_dest_list_t mock_dl = { g_mdl_vtbl, 1, 0, 0, FALSE };
        mock_factory_t mock_cf = { g_mcf_vtbl, 1, &mock_dl };
        DWORD reg_cookie = 0;
        CHECK(p_co_reg(
            &k_clsid_auto_dest_list, &mock_cf, CLSCTX_INPROC_SERVER_VAL,
            REGCLS_MULTIPLEUSE_VAL, &reg_cookie) == S_OK);

        // Seed RecentDocs registry value and a fresh .lnk file.
        HKEY h_rec = NULL;
        CHECK(p_reg_create(
            HKEY_CURRENT_USER, k_rec_key, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_rec, NULL)
            == ERROR_SUCCESS);
        static const WCHAR k_doc[] = L"doc.txt";
        CHECK(p_reg_set(h_rec, L"0", 0, REG_SZ, (const BYTE *)k_doc, (DWORD)sizeof(k_doc))
            == ERROR_SUCCESS);
        g_reg_close(h_rec);

        hf = CreateFileW(
            k_lnk2, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(hf, "lnk2", 4, &wr, NULL));
        CloseHandle(hf);

        CHECK(p_clean_recent() == S_OK);
        CHECK(mock_dl.init_calls == 1 && mock_dl.init_args_ok == TRUE);
        CHECK(mock_dl.clear_calls == 1);
        WCHAR rec_buf[64];
        CHECK(!query_reg_sz(HKEY_CURRENT_USER, k_rec_key, L"0", rec_buf, 64));
        CHECK(GetFileAttributesW(k_lnk2) == INVALID_FILE_ATTRIBUTES);

        // #866 SHExtCoCreateInstance positive + guard pages.
        void *iface = NULL;
        CHECK(p_ext_cocreate(
            &k_clsid_auto_dest_list, NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            &k_iid_auto_dest_list, &iface) == S_OK);
        CHECK(iface == (void *)&mock_dl);
        com_release(iface);

        CHECK(p_ext_cocreate(
            (const GUID *)(guard - 8), NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            &k_iid_auto_dest_list, &iface) == E_POINTER);
        CHECK(p_ext_cocreate(
            &k_clsid_auto_dest_list, NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            (const GUID *)(guard - 8), &iface) == E_POINTER);
        CHECK(p_ext_cocreate(
            &k_clsid_auto_dest_list, NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            &k_iid_auto_dest_list, (void **)(guard - 4)) == E_POINTER);

        // #887 SHExtCoCreateInstanceCheckCategory missing category -> CLASS_E_CLASSNOTAVAILABLE.
        CHECK(p_ext_cocreate_cat(
            &k_clsid_auto_dest_list, &k_test_catid, NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            &k_iid_auto_dest_list, &iface) == HR_CLASS_E_CLASSNOTAVAILABLE);

        // Register category in HKCR, verify unaligned inputs/output succeed.
        HKEY h_cat = NULL;
        CHECK(p_reg_create(
            HKEY_CLASSES_ROOT, k_cat_key, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_cat, NULL)
            == ERROR_SUCCESS);
        g_reg_close(h_cat);

        BYTE u_buf[64];
        memset(u_buf, 0, sizeof(u_buf));
        memcpy(u_buf + 1, &k_clsid_auto_dest_list, sizeof(GUID));
        memcpy(u_buf + 19, &k_test_catid, sizeof(GUID));
        memcpy(u_buf + 37, &k_iid_auto_dest_list, sizeof(GUID));
        void **u_ppv = (void **)(u_buf + 55);
        CHECK(p_ext_cocreate_cat(
            (const GUID *)(u_buf + 1), (const GUID *)(u_buf + 19), NULL,
            CLSCTX_INPROC_SERVER_VAL, 0u, (const GUID *)(u_buf + 37), u_ppv) == S_OK);
        memcpy(&iface, u_ppv, sizeof(iface));
        CHECK(iface == (void *)&mock_dl);
        com_release(iface);

        CHECK(p_ext_cocreate_cat(
            &k_clsid_auto_dest_list, (const GUID *)(guard - 8), NULL,
            CLSCTX_INPROC_SERVER_VAL, 0u, &k_iid_auto_dest_list, &iface) == E_POINTER);

        // Block CLSID in Shell Extensions\Blocked -> E_ACCESSDENIED.
        HKEY h_blk = NULL;
        CHECK(p_reg_create(
            HKEY_CURRENT_USER, k_blk_key, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_blk, NULL)
            == ERROR_SUCCESS);
        static const WCHAR k_empty[] = L"";
        CHECK(p_reg_set(h_blk, k_clsid_str, 0, REG_SZ, (const BYTE *)k_empty, sizeof(k_empty))
            == ERROR_SUCCESS);
        CHECK(p_ext_cocreate(
            &k_clsid_auto_dest_list, NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            &k_iid_auto_dest_list, &iface) == HR_E_ACCESSDENIED);
        CHECK(p_ext_cocreate_cat(
            &k_clsid_auto_dest_list, &k_test_catid, NULL, CLSCTX_INPROC_SERVER_VAL, 0u,
            &k_iid_auto_dest_list, &iface) == HR_E_ACCESSDENIED);
        p_reg_del_val(h_blk, k_clsid_str);
        g_reg_close(h_blk);

        p_reg_del_tree(HKEY_CLASSES_ROOT, k_clsid_root);
        CHECK(p_co_revoke(reg_cookie) == S_OK);

        HKEY h_usf_clean = NULL;
        if (g_reg_open(HKEY_CURRENT_USER, k_usf_key, 0, KEY_WRITE, &h_usf_clean) == ERROR_SUCCESS) {
            p_reg_del_val(h_usf_clean, L"Recent");
            g_reg_close(h_usf_clean);
        }
        RemoveDirectoryW(k_auto_dir);
        RemoveDirectoryW(k_recent_dir);
    }

    // -----------------------------------------------------------------------
    // 7. #824 SHGetFolderTypeFromCanonicalName
    // -----------------------------------------------------------------------
    {
        static const WCHAR k_ft_key[] =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{94D6DDCC-4A68-4175-A374-BD584A510B78}";
        HKEY hk = NULL;
        CHECK(p_reg_create(
            HKEY_LOCAL_MACHINE, k_ft_key, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL)
            == ERROR_SUCCESS);
        static const WCHAR k_music[] = L"Music";
        CHECK(p_reg_set(
            hk, L"CanonicalName", 0, REG_SZ, (const BYTE *)k_music, sizeof(k_music))
            == ERROR_SUCCESS);
        g_reg_close(hk);

        BYTE raw_guid[24];
        GUID *u_ftid = (GUID *)(raw_guid + 3);
        GUID got;
        CHECK(p_ft_from_canon(L"music", u_ftid) == S_OK);
        memcpy(&got, u_ftid, sizeof(got));
        CHECK(guid_eq(&got, &k_foldertype_music));

        CHECK(p_ft_from_canon(L"MusicAlbum", u_ftid) == S_OK);
        memcpy(&got, u_ftid, sizeof(got));
        CHECK(guid_eq(&got, &k_foldertype_music));

        CHECK(p_ft_from_canon(L"NoSuchFolderType110", u_ftid) == E_FAIL);
        memcpy(&got, u_ftid, sizeof(got));
        CHECK(guid_eq(&got, &k_foldertype_invalid));

        CHECK(p_ft_from_canon(NULL, u_ftid) == E_INVALIDARG);
        CHECK(p_ft_from_canon(L"Music", NULL) == E_POINTER);
        CHECK(p_ft_from_canon(L"Music", (GUID *)(guard - 8)) == E_POINTER);
        CHECK(p_ft_from_canon((LPCWSTR)(guard - 2), u_ftid) == E_INVALIDARG);

        p_reg_del_tree(HKEY_LOCAL_MACHINE, k_ft_key);
    }

    // -----------------------------------------------------------------------
    // 8. #862 SHCompareIDsFull
    // -----------------------------------------------------------------------
    {
        void *pidl_a = NULL, *pidl_b = NULL;
        CHECK(p_parse_dn(L"C:\\Windows", NULL, &pidl_a, 0, NULL) == S_OK && pidl_a != NULL);
        CHECK(p_parse_dn(L"C:\\ProgramData", NULL, &pidl_b, 0, NULL) == S_OK && pidl_b != NULL);

        BYTE raw_ord[8];
        int *u_ord = (int *)(raw_ord + 1);
        int ord_val = 99;
        CHECK(p_cmp_ids_full(0, pidl_a, pidl_a, u_ord) == S_OK);
        memcpy(&ord_val, u_ord, sizeof(ord_val));
        CHECK(ord_val == 0);

        HRESULT hr_diff = p_cmp_ids_full((LPARAM)0x10000000L, pidl_a, pidl_b, u_ord);
        CHECK(SUCCEEDED(hr_diff));
        memcpy(&ord_val, u_ord, sizeof(ord_val));
        CHECK(ord_val != 0);

        CHECK(p_cmp_ids_full(0, pidl_a, pidl_b, (int *)(guard - 2)) == E_POINTER);
        CHECK(p_cmp_ids_full(0, guard - 1, pidl_b, u_ord) == E_POINTER);
        memcpy(&ord_val, u_ord, sizeof(ord_val));
        CHECK(ord_val == -1);

        p_il_free(pidl_a);
        p_il_free(pidl_b);
    }

    // -----------------------------------------------------------------------
    // 11. #914 CreateSortColumnArrayFromListDesc
    // -----------------------------------------------------------------------
    {
        mock_list_desc_t mock_ld = { g_mld_vtbl, 1 };
        BYTE raw_ptr[16];
        void **u_sca = (void **)(raw_ptr + 3);
        void *sca = NULL;

        CHECK(p_sort_from_ld(&mock_ld, u_sca) == S_OK);
        memcpy(&sca, u_sca, sizeof(sca));
        CHECK(sca != NULL);

        void **vtbl = *(void ***)sca;
        UINT cnt = 0;
        CHECK(((pfn_sca_get_count)vtbl[3])(sca, &cnt) == S_OK && cnt == 2u);
        sortcolumn_t sc0, sc1;
        CHECK(((pfn_sca_get_at)vtbl[4])(sca, 0u, &sc0) == S_OK);
        CHECK(((pfn_sca_get_at)vtbl[4])(sca, 1u, &sc1) == S_OK);
        CHECK(guid_eq(&sc0.propkey.fmtid, &k_pkey_fmt_a) && sc0.propkey.pid == 10u && sc0.direction == 1);
        CHECK(guid_eq(&sc1.propkey.fmtid, &k_pkey_fmt_b) && sc1.propkey.pid == 4u && sc1.direction == -1);
        com_release(sca);

        CHECK(p_sort_from_ld(&mock_ld, NULL) == E_POINTER);
        CHECK(p_sort_from_ld(&mock_ld, (void **)(guard - 4)) == E_POINTER);
        CHECK(p_sort_from_ld(NULL, u_sca) == E_INVALIDARG);
        CHECK(p_sort_from_ld(guard - 4, u_sca) == E_POINTER);
    }

    // -----------------------------------------------------------------------
    // 12. #1003 SHChangeNotifyAutoplayDrive
    // -----------------------------------------------------------------------
    {
        uintptr_t *slot = p_hwnd_scn();
        CHECK(slot != NULL);
        uintptr_t saved = *slot;

        *slot = 0u;
        CHECK(p_autoplay(L"D:\\") == E_FAIL);

        HWND hwnd = CreateWindowExW(
            0, L"STATIC", L"ZeroSCache110SCN", 0, 0, 0, 1, 1, NULL, NULL, NULL, NULL);
        CHECK(hwnd != NULL);
        *slot = (uintptr_t)hwnd;

        CHECK(p_autoplay((LPCWSTR)(guard - 2)) == E_POINTER);
        CHECK(p_autoplay(L"D:\\media") == S_OK);

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, hwnd, WM_SCN_AUTOPLAY_DRIVE, WM_SCN_AUTOPLAY_DRIVE, PM_REMOVE));
        CHECK(msg.message == WM_SCN_AUTOPLAY_DRIVE && msg.wParam == 3u);

        *slot = saved;
        CHECK(DestroyWindow(hwnd));
    }

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(sh));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_scache110");
    return 0;
}
