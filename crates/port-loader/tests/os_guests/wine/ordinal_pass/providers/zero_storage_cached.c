// Dynamic Win64 guest checks for windows.storage.dll cached-item,
// collection-factory, desktop-folder, filesystem-folder, and file-enumerator
// exports:
//   CCachedShellItem_CreateInstance (#99),
//   CCollectionFactory_CreateInstance (#104),
//   CDesktopFolder_CreateInstanceWithBindContext (#105),
//   CFSFolder_CreateFolder (#109),
//   STORAGE_CEnumFiles_CreateInstance (#536).
// ABI and behavior verified read-only via llvm-objdump against x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef E_UNEXPECTED
#define E_UNEXPECTED ((HRESULT)0x8000FFFFL)
#endif
#ifndef CLASS_E_NOAGGREGATION
#define CLASS_E_NOAGGREGATION ((HRESULT)0x80040110L)
#endif
#ifndef STG_E_ACCESSDENIED
#define STG_E_ACCESSDENIED ((HRESULT)0x80030005L)
#endif
#ifndef E_ACCESSDENIED
#define E_ACCESSDENIED ((HRESULT)0x80070005L)
#endif
#ifndef HR_NOT_SUPPORTED
#define HR_NOT_SUPPORTED ((HRESULT)0x80070032L)
#endif

#define SIGDN_FILESYSPATH_VAL 0x80058000u
#define PSC_NOTINSOURCE_VAL   2u
#define VT_UI4_VAL            19u

#define FIND_DATA_EX_BYTES 616u
#define PFTI_BYTES         1056u

typedef struct {
    GUID fmtid;
    DWORD pid;
} PKEY_W64;

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    UINT64 val1;
    UINT64 val2;
} PV_W64;

typedef struct {
    void *pidlTargetFolder;
    WCHAR szTargetParsingName[260];
    WCHAR szNetworkProvider[260];
    DWORD dwAttributes;
    INT32 csidl;
} PFTI_W64;

typedef struct {
    WIN32_FIND_DATAW fd;
    UINT64 file_id;
    UINT64 reserved_hi;
    UINT64 reserved_hi2;
} FIND_DATA_EX_W64;

typedef HRESULT (WINAPI *pfn_cached_shell_item)(
    void *, void *, void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_collection_factory)(
    void *, void *, void *, DWORD, DWORD, DWORD, DWORD, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_desktop_bind_ctx)(
    void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_fs_folder_create)(
    void *, void *, const void *, const void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_enum_files_create)(
    void *, const GUID *, void **);

typedef HRESULT (WINAPI *pfn_create_bind_ctx)(DWORD, void **);
typedef void    (WINAPI *pfn_cotask_free)(void *);
typedef HRESULT (WINAPI *pfn_ps_create_mem_store)(const GUID *, void **);
typedef HRESULT (WINAPI *pfn_sh_parse_display_name)(LPCWSTR, void *, void **, DWORD, DWORD *);
typedef BOOL    (WINAPI *pfn_sh_path_from_idlist_w)(const void *, LPWSTR);
typedef void *  (WINAPI *pfn_il_find_last_id)(const void *);
typedef void    (WINAPI *pfn_il_free)(void *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishell_folder = {
    0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_folder2 = {
    0x1AC3D9F0u, 0x175Cu, 0x11D1u, {0x95, 0xBE, 0x00, 0x60, 0x97, 0x97, 0xEA, 0x4F}};
static const GUID k_iid_ipersist_idlist = {
    0x1079ACFCu, 0x29BDu, 0x11D3u, {0x8E, 0x0D, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_iparent_and_item = {
    0xB3A4B685u, 0xB685u, 0x4805u, {0x99, 0xD9, 0x5D, 0xEA, 0xD2, 0x87, 0x32, 0x36}};
static const GUID k_iid_ishell_item2 = {
    0x7E9FB0D3u, 0x919Fu, 0x4307u, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_iproperty_store_cache = {
    0x3017056Du, 0x9A91u, 0x4E90u, {0x93, 0x7D, 0x74, 0x6C, 0x72, 0xAB, 0xBF, 0x4F}};
static const GUID k_iid_iproperty_value_provider = {
    0x2AD6C81Cu, 0x42DCu, 0x46B8u, {0x93, 0x1B, 0xEE, 0x0D, 0xB2, 0xA2, 0x0D, 0x1B}};
static const GUID k_iid_ichild_id = {
    0xC412BF5Bu, 0x91EAu, 0x4904u, {0xB3, 0x4A, 0x85, 0x55, 0x04, 0xFB, 0xBF, 0x0B}};
static const GUID k_iid_icollection_factory = {
    0x56028B02u, 0x396Du, 0x4BF4u, {0xAD, 0x8D, 0x03, 0x49, 0x48, 0x90, 0xAE, 0xE0}};
static const GUID k_iid_iitem_collection_init = {
    0x1F074B83u, 0x6468u, 0x453Bu, {0x82, 0xAB, 0x1F, 0x48, 0x89, 0x93, 0x44, 0x37}};
static const GUID k_iid_ienum_files = {
    0x4E31E71Du, 0x945Bu, 0x471Du, {0x88, 0xA9, 0x06, 0x1B, 0x20, 0x7F, 0xAC, 0xAA}};
static const GUID k_iid_iobject_with_site = {
    0xFC4801A3u, 0x2BA9u, 0x11CFu, {0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52}};
static const GUID k_iid_custom_result = {
    0x12345678u, 0x9ABCu, 0x4DEFu, {0x80, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD}};
static const GUID k_fmtid_summary = {
    0xF29F85E0u, 0x4FF9u, 0x1068u, {0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9}};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT com_qi(void *obj, const GUID *riid, void **ppv) {
    typedef HRESULT (WINAPI *fn_t)(void *, const GUID *, void **);
    void **vt = *(void ***)obj;
    return ((fn_t)vt[0])(obj, riid, ppv);
}

static ULONG com_release(void *obj) {
    typedef ULONG (WINAPI *fn_t)(void *);
    void **vt = *(void ***)obj;
    return ((fn_t)vt[2])(obj);
}

// --- Guest Tracked IUnknown ---
typedef struct {
    void **vtbl;
    LONG refs;
} guest_unk;

static HRESULT WINAPI gu_qi(void *self, const GUID *riid, void **ppv) {
    guest_unk *o = (guest_unk *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gu_addref(void *self) {
    guest_unk *o = (guest_unk *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG WINAPI gu_release(void *self) {
    guest_unk *o = (guest_unk *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static void *g_unk_vtbl[3] = {
    (void *)gu_qi,
    (void *)gu_addref,
    (void *)gu_release,
};

// --- Guest IChildId ---
typedef struct {
    void **vtbl;
    LONG refs;
    int get_calls;
    const void *pidl;
} guest_child_id;

static HRESULT WINAPI gcid_qi(void *self, const GUID *riid, void **ppv) {
    guest_child_id *o = (guest_child_id *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ichild_id)) {
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gcid_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_child_id *)self)->refs);
}

static ULONG WINAPI gcid_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_child_id *)self)->refs);
}

static const void *WINAPI gcid_get_idlist(void *self) {
    guest_child_id *o = (guest_child_id *)self;
    o->get_calls++;
    return o->pidl;
}

static void *g_child_id_vtbl[4] = {
    (void *)gcid_qi,
    (void *)gcid_addref,
    (void *)gcid_release,
    (void *)gcid_get_idlist,
};

// --- Guest IItemCollectionInit (11-arg slot 3) ---
typedef struct {
    void **vtbl;
    LONG refs;
    int init_calls;
    UINT64 captured[11];
} guest_coll_init;

static HRESULT WINAPI gci_qi(void *self, const GUID *riid, void **ppv) {
    guest_coll_init *o = (guest_coll_init *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) ||
        guid_eq(riid, &k_iid_iitem_collection_init) ||
        guid_eq(riid, &k_iid_custom_result)) {
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gci_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_coll_init *)self)->refs);
}

static ULONG WINAPI gci_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_coll_init *)self)->refs);
}

static HRESULT WINAPI gci_init_collection(
    void *self,
    DWORD a1,
    void *a2,
    void *a3,
    void *a4,
    DWORD a5,
    DWORD a6,
    void *a7,
    DWORD a8,
    DWORD a9,
    void *a10) {
    guest_coll_init *o = (guest_coll_init *)self;
    o->init_calls++;
    o->captured[0] = (UINT64)(UINT_PTR)self;
    o->captured[1] = (UINT64)a1;
    o->captured[2] = (UINT64)(UINT_PTR)a2;
    o->captured[3] = (UINT64)(UINT_PTR)a3;
    o->captured[4] = (UINT64)(UINT_PTR)a4;
    o->captured[5] = (UINT64)a5;
    o->captured[6] = (UINT64)a6;
    o->captured[7] = (UINT64)(UINT_PTR)a7;
    o->captured[8] = (UINT64)a8;
    o->captured[9] = (UINT64)a9;
    o->captured[10] = (UINT64)(UINT_PTR)a10;
    return S_OK;
}

static void *g_coll_init_vtbl[4] = {
    (void *)gci_qi,
    (void *)gci_addref,
    (void *)gci_release,
    (void *)gci_init_collection,
};

static BOOL write_small_file(LPCWSTR path, const char *text) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    DWORD len = (DWORD)strlen(text);
    BOOL ok = WriteFile(h, text, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

int main(void) {
    CHECK(sizeof(PKEY_W64) == 20);
    CHECK(sizeof(PV_W64) == 24);
    CHECK(sizeof(PFTI_W64) == PFTI_BYTES);
    CHECK(offsetof(PFTI_W64, szTargetParsingName) == 8);
    CHECK(offsetof(PFTI_W64, szNetworkProvider) == 528);
    CHECK(offsetof(PFTI_W64, dwAttributes) == 1048);
    CHECK(offsetof(PFTI_W64, csidl) == 1052);
    CHECK(sizeof(FIND_DATA_EX_W64) == FIND_DATA_EX_BYTES);
    CHECK(offsetof(FIND_DATA_EX_W64, file_id) == 0x250);

    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE psys = LoadLibraryW(L"propsys.dll");
    CHECK(ws && sh32 && ole && psys);
    CHECK(is_port_builtin(ws) && is_port_builtin(sh32) &&
          is_port_builtin(ole) && is_port_builtin(psys));

    pfn_cached_shell_item p_cached_item =
        (pfn_cached_shell_item)(void *)GetProcAddress(ws, "CCachedShellItem_CreateInstance");
    pfn_collection_factory p_coll_factory =
        (pfn_collection_factory)(void *)GetProcAddress(ws, "CCollectionFactory_CreateInstance");
    pfn_desktop_bind_ctx p_desktop_bc =
        (pfn_desktop_bind_ctx)(void *)GetProcAddress(ws, "CDesktopFolder_CreateInstanceWithBindContext");
    pfn_fs_folder_create p_fs_folder =
        (pfn_fs_folder_create)(void *)GetProcAddress(ws, "CFSFolder_CreateFolder");
    pfn_enum_files_create p_enum_files =
        (pfn_enum_files_create)(void *)GetProcAddress(ws, "STORAGE_CEnumFiles_CreateInstance");
    CHECK(p_cached_item && p_coll_factory && p_desktop_bc && p_fs_folder && p_enum_files);

    pfn_create_bind_ctx p_create_bc =
        (pfn_create_bind_ctx)(void *)GetProcAddress(ole, "CreateBindCtx");
    pfn_cotask_free p_co_free =
        (pfn_cotask_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    pfn_ps_create_mem_store p_create_store =
        (pfn_ps_create_mem_store)(void *)GetProcAddress(psys, "PSCreateMemoryPropertyStore");
    pfn_sh_parse_display_name p_parse_dn =
        (pfn_sh_parse_display_name)(void *)GetProcAddress(ws, "SHParseDisplayName");
    pfn_sh_path_from_idlist_w p_path_from_il =
        (pfn_sh_path_from_idlist_w)(void *)GetProcAddress(ws, "SHGetPathFromIDListW");
    pfn_il_find_last_id p_il_last =
        (pfn_il_find_last_id)(void *)GetProcAddress(ws, "ILFindLastID");
    pfn_il_free p_il_free =
        (pfn_il_free)(void *)GetProcAddress(ws, "ILFree");
    CHECK(p_create_bc && p_co_free && p_create_store && p_parse_dn &&
          p_path_from_il && p_il_last && p_il_free);

    // Prepare isolated temp workspace.
    WCHAR temp_base[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_base);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    WCHAR root_dir[MAX_PATH];
    WCHAR sub_dir[MAX_PATH];
    WCHAR memo_file[MAX_PATH];
    WCHAR bin_file[MAX_PATH];
    WCHAR sub_file[MAX_PATH];
    _snwprintf(root_dir, MAX_PATH, L"%sws_cached_%lu", temp_base, (unsigned long)GetCurrentProcessId());
    _snwprintf(sub_dir, MAX_PATH, L"%s\\SubTarget", root_dir);
    _snwprintf(memo_file, MAX_PATH, L"%s\\memo.txt", root_dir);
    _snwprintf(bin_file, MAX_PATH, L"%s\\two.bin", root_dir);
    _snwprintf(sub_file, MAX_PATH, L"%s\\alpha.txt", sub_dir);
    CHECK(CreateDirectoryW(root_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(sub_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(write_small_file(memo_file, "cached-content"));
    CHECK(write_small_file(bin_file, "22222"));
    CHECK(write_small_file(sub_file, "ok"));

    // Non-executable data buffer for verifying executable vtable slot checks.
    BYTE rw_data[16] = {0x90, 0x90, 0xC3};
    void *non_exec_vtbl[8] = {
        rw_data, rw_data, rw_data, rw_data, rw_data, rw_data, rw_data, rw_data};
    void *non_exec_obj = (void *)non_exec_vtbl;

    // ------------------------------------------------------------------
    // 1. CDesktopFolder_CreateInstanceWithBindContext
    // ------------------------------------------------------------------
    BYTE desk_raw[12];
    memset(desk_raw, 0xA5, sizeof(desk_raw));
    CHECK(p_desktop_bc(NULL, NULL, &k_iid_ishell_folder, (void **)(desk_raw + 1)) == S_OK);
    CHECK(desk_raw[0] == 0xA5 && desk_raw[9] == 0xA5);
    void *desktop = NULL;
    memcpy(&desktop, desk_raw + 1, sizeof(desktop));
    CHECK(desktop != NULL);

    void *pbc = NULL;
    CHECK(p_create_bc(0, &pbc) == S_OK && pbc != NULL);
    void *desktop2 = NULL;
    CHECK(p_desktop_bc(NULL, pbc, &k_iid_ishell_folder, &desktop2) == S_OK && desktop2 != NULL);

    void *bad_out = (void *)(UINT_PTR)1;
    CHECK(p_desktop_bc(NULL, NULL, &k_iid_ishell_folder, NULL) == E_POINTER);
    CHECK(p_desktop_bc(NULL, NULL, NULL, &bad_out) == E_POINTER && bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_desktop_bc(desktop, NULL, &k_iid_ishell_folder, &bad_out) == CLASS_E_NOAGGREGATION &&
          bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_desktop_bc(NULL, &non_exec_obj, &k_iid_ishell_folder, &bad_out) == E_POINTER &&
          bad_out == NULL);
    com_release(desktop2);

    // ------------------------------------------------------------------
    // 2. CFSFolder_CreateFolder
    // ------------------------------------------------------------------
    void *root_pidl = NULL;
    void *memo_pidl = NULL;
    CHECK(p_parse_dn(root_dir, NULL, &root_pidl, 0, NULL) == S_OK && root_pidl != NULL);
    CHECK(p_parse_dn(memo_file, NULL, &memo_pidl, 0, NULL) == S_OK && memo_pidl != NULL);

    PFTI_W64 pfti;
    memset(&pfti, 0, sizeof(pfti));
    wcsncpy(pfti.szTargetParsingName, sub_dir, 259);
    pfti.dwAttributes = FILE_ATTRIBUTE_DIRECTORY;
    pfti.csidl = -1;

    BYTE fs_raw[12];
    memset(fs_raw, 0x5C, sizeof(fs_raw));
    CHECK(p_fs_folder(NULL, pbc, root_pidl, &pfti, &k_iid_ipersist_folder2,
                      (void **)(fs_raw + 1)) == S_OK);
    CHECK(fs_raw[0] == 0x5C && fs_raw[9] == 0x5C);
    void *pf2 = NULL;
    memcpy(&pf2, fs_raw + 1, sizeof(pf2));
    CHECK(pf2 != NULL);

    typedef HRESULT (WINAPI *pfn_get_cur_folder)(void *, void **);
    void *cur_pidl = NULL;
    CHECK(((pfn_get_cur_folder)(*(void ***)pf2)[5])(pf2, &cur_pidl) == S_OK && cur_pidl != NULL);
    WCHAR cur_path[MAX_PATH];
    CHECK(p_path_from_il(cur_pidl, cur_path) != FALSE);
    CHECK(_wcsicmp(cur_path, root_dir) == 0);
    p_il_free(cur_pidl);
    com_release(pf2);

    // Reject network provider in PERSIST_FOLDER_TARGET_INFO and non-exec pbc.
    PFTI_W64 net_pfti = pfti;
    wcscpy(net_pfti.szNetworkProvider, L"Microsoft Windows Network");
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_fs_folder(NULL, NULL, root_pidl, &net_pfti, &k_iid_ishell_folder, &bad_out) ==
          HR_NOT_SUPPORTED && bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_fs_folder(NULL, &non_exec_obj, root_pidl, NULL, &k_iid_ishell_folder, &bad_out) ==
          E_POINTER && bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_fs_folder(desktop, NULL, root_pidl, NULL, &k_iid_ishell_folder, &bad_out) ==
          CLASS_E_NOAGGREGATION && bad_out == NULL);

    // Normal CFSFolder without target shortcut for CCachedShellItem parent.
    void *fs_folder = NULL;
    CHECK(p_fs_folder(NULL, NULL, root_pidl, NULL, &k_iid_ishell_folder, &fs_folder) == S_OK &&
          fs_folder != NULL);

    // ------------------------------------------------------------------
    // 3. CCachedShellItem_CreateInstance
    // ------------------------------------------------------------------
    void *child_pidl_ptr = p_il_last(memo_pidl);
    CHECK(child_pidl_ptr != NULL);
    guest_child_id g_child = {g_child_id_vtbl, 1, 0, child_pidl_ptr};
    guest_unk g_extra = {g_unk_vtbl, 1};

    void *store = NULL;
    CHECK(p_create_store(&k_iid_iproperty_store_cache, &store) == S_OK && store != NULL);

    PKEY_W64 key = {k_fmtid_summary, 42u};
    PV_W64 pv_in = {VT_UI4_VAL, 0, 0, 0, 777u, 0};
    typedef HRESULT (WINAPI *pfn_ps_set_value)(void *, const PKEY_W64 *, const PV_W64 *);
    typedef HRESULT (WINAPI *pfn_ps_set_state)(void *, const PKEY_W64 *, DWORD);
    CHECK(((pfn_ps_set_value)(*(void ***)store)[6])(store, &key, &pv_in) == S_OK);

    BYTE cached_raw[12];
    memset(cached_raw, 0x33, sizeof(cached_raw));
    CHECK(p_cached_item(fs_folder, &g_child, store, &g_extra, &k_iid_ishell_item2,
                        (void **)(cached_raw + 1)) == S_OK);
    CHECK(cached_raw[0] == 0x33 && cached_raw[9] == 0x33);
    void *item2 = NULL;
    memcpy(&item2, cached_raw + 1, sizeof(item2));
    CHECK(item2 != NULL);
    CHECK(g_child.get_calls == 1 && g_child.refs == 2 && g_extra.refs == 2);

    // IShellItem::GetDisplayName (slot 5) & IShellItem2::GetUInt32 (slot 18).
    typedef HRESULT (WINAPI *pfn_get_dn)(void *, DWORD, LPWSTR *);
    typedef HRESULT (WINAPI *pfn_get_u32)(void *, const PKEY_W64 *, UINT32 *);
    LPWSTR dn = NULL;
    CHECK(((pfn_get_dn)(*(void ***)item2)[5])(item2, SIGDN_FILESYSPATH_VAL, &dn) == S_OK && dn);
    CHECK(_wcsicmp(dn, memo_file) == 0);
    p_co_free(dn);

    UINT32 u32_val = 0;
    CHECK(((pfn_get_u32)(*(void ***)item2)[18])(item2, &key, &u32_val) == S_OK && u32_val == 777u);

    // IPropertyValueProvider (verified GUID 2ad6c81c-42dc-46b8-931b-ee0db2a20d1b).
    void *prov = NULL;
    CHECK(com_qi(item2, &k_iid_iproperty_value_provider, &prov) == S_OK && prov != NULL);
    typedef HRESULT (WINAPI *pfn_pvp_get)(void *, const PKEY_W64 *, DWORD, PV_W64 *);
    typedef HRESULT (WINAPI *pfn_pvp_set)(void *, const PKEY_W64 *, DWORD, const PV_W64 *);
    typedef HRESULT (WINAPI *pfn_pvp_has)(void *, const PKEY_W64 *);
    CHECK(((pfn_pvp_has)(*(void ***)prov)[5])(prov, &key) == S_OK);
    PV_W64 pv_new = {VT_UI4_VAL, 0, 0, 0, 999u, 0};
    CHECK(((pfn_pvp_set)(*(void ***)prov)[4])(prov, &key, 0, &pv_new) == STG_E_ACCESSDENIED);
    CHECK(((pfn_pvp_set)(*(void ***)prov)[4])(prov, &key, 1, &pv_new) == S_OK);
    PV_W64 pv_out;
    memset(&pv_out, 0xCC, sizeof(pv_out));
    CHECK(((pfn_pvp_get)(*(void ***)prov)[3])(prov, &key, 1, &pv_out) == S_OK);
    CHECK(pv_out.vt == VT_UI4_VAL && (UINT32)pv_out.val1 == 999u);
    CHECK(((pfn_ps_set_state)(*(void ***)store)[10])(store, &key, PSC_NOTINSOURCE_VAL) == S_OK);
    CHECK(((pfn_pvp_has)(*(void ***)prov)[5])(prov, &key) == E_FAIL);
    com_release(prov);

    // IPersistIDList & IParentAndItem tearoffs.
    void *pidl_iface = NULL;
    CHECK(com_qi(item2, &k_iid_ipersist_idlist, &pidl_iface) == S_OK && pidl_iface != NULL);
    void *rt_pidl = NULL;
    CHECK(((pfn_get_cur_folder)(*(void ***)pidl_iface)[5])(pidl_iface, &rt_pidl) == S_OK && rt_pidl);
    p_il_free(rt_pidl);
    com_release(pidl_iface);

    void *pai = NULL;
    CHECK(com_qi(item2, &k_iid_iparent_and_item, &pai) == S_OK && pai != NULL);
    typedef HRESULT (WINAPI *pfn_get_pai)(void *, void **, void **, void **);
    void *out_parent_pidl = NULL, *out_psf = NULL, *out_child_pidl = NULL;
    CHECK(((pfn_get_pai)(*(void ***)pai)[4])(pai, &out_parent_pidl, &out_psf, &out_child_pidl) == S_OK);
    CHECK(out_parent_pidl && out_psf && out_child_pidl);
    p_il_free(out_parent_pidl);
    p_il_free(out_child_pidl);
    com_release(out_psf);
    com_release(pai);

    com_release(item2);
    CHECK(g_child.refs == 1 && g_extra.refs == 1);

    // Negative CCachedShellItem checks: non-exec slot, non-cache store, null required args.
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_cached_item(NULL, &g_child, store, NULL, &k_iid_ishell_item2, &bad_out) ==
          E_INVALIDARG && bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_cached_item(fs_folder, &g_child, &g_extra, NULL, &k_iid_ishell_item2, &bad_out) ==
          E_NOINTERFACE && bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_cached_item(fs_folder, &non_exec_obj, store, NULL, &k_iid_ishell_item2, &bad_out) ==
          E_POINTER && bad_out == NULL);
    CHECK(g_child.refs == 1 && g_extra.refs == 1);

    // ------------------------------------------------------------------
    // 4. CCollectionFactory_CreateInstance + ICollectionFactory::CreateCollection
    // ------------------------------------------------------------------
    guest_unk cf_item = {g_unk_vtbl, 1};
    guest_unk cf_shape = {g_unk_vtbl, 1};
    guest_unk cf_svc = {g_unk_vtbl, 1};

    BYTE cf_raw[12];
    memset(cf_raw, 0x44, sizeof(cf_raw));
    CHECK(p_coll_factory(&cf_item, &cf_shape, &cf_svc, 0x14u, 0x15u, 0x16u, 0x17u, 0x18u,
                         &k_iid_icollection_factory, (void **)(cf_raw + 1)) == S_OK);
    CHECK(cf_raw[0] == 0x44 && cf_raw[9] == 0x44);
    void *factory = NULL;
    memcpy(&factory, cf_raw + 1, sizeof(factory));
    CHECK(factory != NULL);
    CHECK(cf_item.refs == 2 && cf_shape.refs == 2 && cf_svc.refs == 2);

    guest_coll_init g_coll;
    memset(&g_coll, 0, sizeof(g_coll));
    g_coll.vtbl = g_coll_init_vtbl;
    g_coll.refs = 1;

    typedef HRESULT (WINAPI *pfn_create_coll)(
        void *, DWORD, void *, void *, void *, void *, const GUID *, void **);
    void *tag_p4 = (void *)(UINT_PTR)0x11112222u;
    void *tag_p5 = (void *)(UINT_PTR)0x33334444u;
    void *out_coll = NULL;
    CHECK(((pfn_create_coll)(*(void ***)factory)[3])(
              factory, 0, &g_coll, tag_p4, tag_p5, NULL, &k_iid_custom_result, &out_coll) == S_OK);
    CHECK(out_coll == &g_coll && g_coll.init_calls == 1 && g_coll.refs == 2);
    CHECK(g_coll.captured[0] == (UINT64)(UINT_PTR)&g_coll);
    CHECK(g_coll.captured[1] == 0x16u);
    CHECK(g_coll.captured[2] == (UINT64)(UINT_PTR)tag_p4);
    CHECK(g_coll.captured[3] == (UINT64)(UINT_PTR)&cf_shape);
    CHECK(g_coll.captured[4] == (UINT64)(UINT_PTR)&cf_svc);
    CHECK(g_coll.captured[5] == 0x14u);
    CHECK(g_coll.captured[6] == 0x15u);
    CHECK(g_coll.captured[7] == (UINT64)(UINT_PTR)tag_p5);
    CHECK(g_coll.captured[8] == 0x17u);
    CHECK(g_coll.captured[9] == 0x18u);
    CHECK(g_coll.captured[10] == (UINT64)(UINT_PTR)factory);
    com_release(out_coll);
    CHECK(g_coll.refs == 1);

    // NULL punkColl returns honest E_NOTIMPL; non-exec punkColl returns E_POINTER.
    bad_out = (void *)(UINT_PTR)1;
    CHECK(((pfn_create_coll)(*(void ***)factory)[3])(
              factory, 0, NULL, NULL, NULL, NULL, &k_iid_iunknown, &bad_out) == E_NOTIMPL &&
          bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(((pfn_create_coll)(*(void ***)factory)[3])(
              factory, 0, &non_exec_obj, NULL, NULL, NULL, &k_iid_iunknown, &bad_out) ==
          E_POINTER && bad_out == NULL);

    com_release(factory);
    CHECK(cf_item.refs == 1 && cf_shape.refs == 1 && cf_svc.refs == 1);

    // ------------------------------------------------------------------
    // 5. STORAGE_CEnumFiles_CreateInstance
    // ------------------------------------------------------------------
    BYTE ef_raw[12];
    memset(ef_raw, 0x77, sizeof(ef_raw));
    CHECK(p_enum_files(NULL, &k_iid_ienum_files, (void **)(ef_raw + 1)) == S_OK);
    CHECK(ef_raw[0] == 0x77 && ef_raw[9] == 0x77);
    void *ef = NULL;
    memcpy(&ef, ef_raw + 1, sizeof(ef));
    CHECK(ef != NULL);

    typedef HRESULT (WINAPI *pfn_ef_first_file)(void *, LPCWSTR, DWORD, void *);
    typedef HRESULT (WINAPI *pfn_ef_first)(void *, LPCWSTR, void *);
    typedef HRESULT (WINAPI *pfn_ef_first_handler)(void *, LPCWSTR, void *, HWND, void *);
    typedef HRESULT (WINAPI *pfn_ef_slot6)(void *, void *, void *, void *, void *);
    typedef HRESULT (WINAPI *pfn_ef_next)(void *, void *);
    typedef HRESULT (WINAPI *pfn_ef_set_class)(void *, DWORD);

    BYTE fd_raw[FIND_DATA_EX_BYTES + 4];
    memset(fd_raw, 0xEE, sizeof(fd_raw));
    void *fd_unaligned = fd_raw + 1;

    CHECK(((pfn_ef_next)(*(void ***)ef)[7])(ef, fd_unaligned) == E_UNEXPECTED);
    CHECK(((pfn_ef_set_class)(*(void ***)ef)[8])(ef, 3u) == E_INVALIDARG);
    CHECK(((pfn_ef_set_class)(*(void ***)ef)[8])(ef, 0u) == S_OK);
    CHECK(((pfn_ef_first)(*(void ***)ef)[4])(ef, L"\\\\server\\share", fd_unaligned) ==
          E_ACCESSDENIED);
    CHECK(((pfn_ef_slot6)(*(void ***)ef)[6])(ef, NULL, NULL, NULL, NULL) == E_NOTIMPL);

    int saw_memo = 0, saw_bin = 0;
    HRESULT ehr = ((pfn_ef_first)(*(void ***)ef)[4])(ef, root_dir, fd_unaligned);
    CHECK(ehr == S_OK);
    CHECK(fd_raw[0] == 0xEE && fd_raw[FIND_DATA_EX_BYTES + 1] == 0xEE);
    CHECK(((pfn_ef_set_class)(*(void ***)ef)[8])(ef, 1u) == E_UNEXPECTED);
    while (ehr == S_OK) {
        FIND_DATA_EX_W64 cur;
        memcpy(&cur, fd_unaligned, sizeof(cur));
        if (_wcsicmp(cur.fd.cFileName, L"memo.txt") == 0) {
            CHECK(cur.file_id != 0);
            saw_memo = 1;
        } else if (_wcsicmp(cur.fd.cFileName, L"two.bin") == 0) {
            CHECK(cur.file_id != 0);
            saw_bin = 1;
        }
        ehr = ((pfn_ef_next)(*(void ***)ef)[7])(ef, fd_unaligned);
    }
    CHECK(ehr == S_FALSE && saw_memo && saw_bin);
    com_release(ef);

    // Fresh enumerator: SetInfoClass(1) -> file_id == 0, FindFirstFile wildcard, IObjectWithSite.
    void *ef2 = NULL;
    CHECK(p_enum_files(NULL, &k_iid_ienum_files, &ef2) == S_OK && ef2 != NULL);
    CHECK(((pfn_ef_set_class)(*(void ***)ef2)[8])(ef2, 1u) == S_OK);
    WCHAR pattern[MAX_PATH];
    _snwprintf(pattern, MAX_PATH, L"%s\\*.bin", root_dir);
    FIND_DATA_EX_W64 fd2;
    CHECK(((pfn_ef_first_file)(*(void ***)ef2)[3])(ef2, pattern, 0, &fd2) == S_OK);
    CHECK(_wcsicmp(fd2.fd.cFileName, L"two.bin") == 0 && fd2.file_id == 0);
    CHECK(((pfn_ef_next)(*(void ***)ef2)[7])(ef2, &fd2) == S_FALSE);

    // FindFirstWithHandler (slot 5) succeeds on local folder.
    CHECK(((pfn_ef_first_handler)(*(void ***)ef2)[5])(ef2, sub_dir, &fd2, NULL, NULL) == S_OK);

    // IObjectWithSite roundtrip + lifetime + non-exec rejection.
    void *ows = NULL;
    CHECK(com_qi(ef2, &k_iid_iobject_with_site, &ows) == S_OK && ows != NULL);
    typedef HRESULT (WINAPI *pfn_set_site)(void *, void *);
    typedef HRESULT (WINAPI *pfn_get_site)(void *, const GUID *, void **);
    guest_unk site = {g_unk_vtbl, 1};
    CHECK(((pfn_set_site)(*(void ***)ows)[3])(ows, &non_exec_obj) == E_POINTER);
    CHECK(((pfn_set_site)(*(void ***)ows)[3])(ows, &site) == S_OK && site.refs == 2);
    void *got_site = NULL;
    CHECK(((pfn_get_site)(*(void ***)ows)[4])(ows, &k_iid_iunknown, &got_site) == S_OK);
    CHECK(got_site == &site && site.refs == 3);
    com_release(got_site);
    com_release(ows);
    com_release(ef2);
    CHECK(site.refs == 1);

    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_enum_files(desktop, &k_iid_ienum_files, &bad_out) == CLASS_E_NOAGGREGATION &&
          bad_out == NULL);

    // Release remaining objects and clean up only our created files/dirs.
    com_release(store);
    com_release(fs_folder);
    com_release(pbc);
    com_release(desktop);
    p_il_free(memo_pidl);
    p_il_free(root_pidl);

    CHECK(DeleteFileW(sub_file));
    CHECK(RemoveDirectoryW(sub_dir));
    CHECK(DeleteFileW(memo_file));
    CHECK(DeleteFileW(bin_file));
    CHECK(RemoveDirectoryW(root_dir));

    puts("PASS zero_storage_cached");
    return 0;
}
