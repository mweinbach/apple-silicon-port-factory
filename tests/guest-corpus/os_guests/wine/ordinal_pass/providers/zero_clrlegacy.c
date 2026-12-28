// Dynamic Win64 guest test for verified legacy CLR exports:
// - mscoree.dll: RuntimeOpenImage, RuntimeOSHandle, RuntimeReleaseHandle, PostError (@18)
// - mscorwks.dll: PostErrorVA, DllGetClassObjectInternal,
//                 GetHistoryFileDirectory, CopyPDBs,
//                 PreBindAssembly, PreBindAssemblyEx
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *runtime_open_fn)(LPCWSTR, void **);
typedef HRESULT (WINAPI *runtime_os_fn)(void *, HMODULE *);
typedef HRESULT (WINAPI *runtime_rel_fn)(void *);
typedef HRESULT (__cdecl *post_error_fn)(HRESULT, ...);
typedef HRESULT (__cdecl *post_error_va_fn)(HRESULT, const void *);
typedef HRESULT (WINAPI *dll_gco_fn)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *get_hist_dir_fn)(LPWSTR, DWORD *);
typedef HRESULT (WINAPI *copy_pdbs_fn)(void *);
typedef HRESULT (WINAPI *prebind_fn)(void *, void *, void *, void **, void *);
typedef HRESULT (WINAPI *prebind_ex_fn)(void *, void *, void *, LPCWSTR, void **, void *);
typedef HRESULT (WINAPI *create_app_ctx_fn)(void *, void **);
typedef HRESULT (WINAPI *create_asm_name_fn)(void **, LPCWSTR, DWORD, void *);
typedef HRESULT (WINAPI *get_real_proc_fn)(LPCSTR, void **);
typedef HRESULT (WINAPI *set_err_info_fn)(DWORD, void *);
typedef HRESULT (WINAPI *get_err_info_fn)(DWORD, void **);
typedef void (WINAPI *sys_free_str_fn)(WCHAR *);

// Minimal synthetic PE32+ metadata-only assembly ("Probe", v1.0.0.0, unsigned).
static const BYTE probe_image[1536] = {
    [0]=0x4d, [1]=0x5a, [60]=0x80, [128]=0x50, [129]=0x45, [132]=0x64, [133]=0x86,
    [134]=0x01, [148]=0xf0, [150]=0x22, [151]=0x20, [152]=0x0b, [153]=0x02, [179]=0x40,
    [180]=0x01, [185]=0x10, [189]=0x02, [209]=0x20, [213]=0x02, [220]=0x03, [260]=0x10,
    [377]=0x10, [380]=0x48, [392]=0x2e, [393]=0x6d, [394]=0x65, [395]=0x74, [396]=0x61,
    [401]=0x04, [405]=0x10, [409]=0x04, [413]=0x02, [428]=0x40, [431]=0x40, [512]=0x48,
    [516]=0x02, [518]=0x05, [520]=0x80, [521]=0x10, [524]=0x30, [525]=0x01, [528]=0x01,
    [545]=0x13, [548]=0x80, [640]=0x42, [641]=0x53, [642]=0x4a, [643]=0x42, [644]=0x01,
    [646]=0x01, [652]=0x0c, [656]=0x76, [657]=0x34, [658]=0x2e, [659]=0x30, [660]=0x2e,
    [661]=0x33, [662]=0x30, [663]=0x33, [664]=0x31, [665]=0x39, [670]=0x03, [672]=0x50,
    [676]=0x34, [680]=0x23, [681]=0x7e, [684]=0x84, [688]=0x08, [692]=0x23, [693]=0x53,
    [694]=0x74, [695]=0x72, [696]=0x69, [697]=0x6e, [698]=0x67, [699]=0x73, [704]=0x8c,
    [708]=0xa4, [712]=0x23, [713]=0x42, [714]=0x6c, [715]=0x6f, [716]=0x62, [724]=0x02,
    [727]=0x01, [732]=0x01, [744]=0x01, [748]=0x04, [749]=0x80, [752]=0x01, [760]=0x01,
    [764]=0x00, [766]=0x01, [773]=0x50, [774]=0x72, [775]=0x6f, [776]=0x62, [777]=0x65,
    [781]=0x80, [782]=0xa0,
};

static const GUID kCLSID_CorMetaDataDispenser =
    {0xe5cb7a31, 0x7512, 0x11d2, {0x89, 0xce, 0x00, 0x80, 0xc7, 0x92, 0xe5, 0xd8}};
static const GUID kCLSID_CLRRuntimeHost =
    {0x90f1a06e, 0x7712, 0x4762, {0x86, 0xb5, 0x7a, 0x5e, 0xba, 0x6b, 0xdb, 0x02}};
static const GUID kCLSID_Unknown =
    {0x12345678, 0x2222, 0x3333, {0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb}};
static const GUID kIID_IClassFactory =
    {0x00000001, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IMetaDataDispenser =
    {0x809c652e, 0x7396, 0x11d2, {0x97, 0x71, 0x00, 0xa0, 0xc9, 0xb4, 0xd5, 0x0c}};
static const GUID kIID_ICLRRuntimeHost =
    {0x90f1a06c, 0x7712, 0x4762, {0x86, 0xb5, 0x7a, 0x5e, 0xba, 0x6b, 0xdb, 0x02}};

static ULONG com_release(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vt = *(void ***)obj;
    return ((rel_fn)vt[2])(obj);
}

static BOOL write_file_bytes(LPCWSTR path, const void *data, DWORD len) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

static BOOL read_file_exact(LPCWSTR path, const char *expected, DWORD len) {
    HANDLE f = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    char buf[64];
    DWORD got = 0;
    BOOL ok = ReadFile(f, buf, sizeof(buf), &got, NULL);
    CloseHandle(f);
    return ok && got == len && memcmp(buf, expected, len) == 0;
}

// ---------------------------------------------------------------------------
// Guest COM stubs for CopyPDBs (IAssembly, IAssemblyName, IAssemblyModuleImport)
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    WCHAR codebase[512];
} GuestName;

static HRESULT WINAPI gn_qi(void *self, const GUID *riid, void **out) {
    (void)riid;
    if (!out) return E_POINTER;
    *out = self;
    ((GuestName *)self)->refs++;
    return S_OK;
}
static ULONG WINAPI gn_addref(void *self) { return (ULONG)++((GuestName *)self)->refs; }
static ULONG WINAPI gn_release(void *self) { return (ULONG)--((GuestName *)self)->refs; }
static HRESULT WINAPI gn_get_prop(void *self, DWORD id, void *pv, DWORD *pcb) {
    GuestName *n = (GuestName *)self;
    if (id != 13 || !pcb) return E_INVALIDARG; // ASM_NAME_CODEBASE_URL == 13
    DWORD need = (DWORD)((wcslen(n->codebase) + 1) * sizeof(WCHAR));
    DWORD cap = *pcb;
    *pcb = need;
    if (!pv || cap < need) return (HRESULT)0x8007007a;
    memcpy(pv, n->codebase, need);
    return S_OK;
}
static void *gn_vtbl[5] = {
    (void *)gn_qi, (void *)gn_addref, (void *)gn_release, NULL, (void *)gn_get_prop,
};

typedef struct {
    void **vtbl;
    LONG refs;
    WCHAR mod_path[MAX_PATH];
} GuestMod;

static HRESULT WINAPI gm_qi(void *self, const GUID *riid, void **out) {
    (void)riid;
    if (!out) return E_POINTER;
    *out = self;
    ((GuestMod *)self)->refs++;
    return S_OK;
}
static ULONG WINAPI gm_addref(void *self) { return (ULONG)++((GuestMod *)self)->refs; }
static ULONG WINAPI gm_release(void *self) { return (ULONG)--((GuestMod *)self)->refs; }
static HRESULT WINAPI gm_get_path(void *self, LPWSTR buf, DWORD *pcch) {
    GuestMod *m = (GuestMod *)self;
    DWORD need = (DWORD)(wcslen(m->mod_path) + 1);
    if (!pcch || !buf || *pcch < need) {
        if (pcch) *pcch = need;
        return (HRESULT)0x8007007a;
    }
    memcpy(buf, m->mod_path, need * sizeof(WCHAR));
    *pcch = need;
    return S_OK;
}
static BOOL WINAPI gm_is_avail(void *self) { (void)self; return TRUE; }
static void *gm_vtbl[20] = {
    [0] = (void *)gm_qi,
    [1] = (void *)gm_addref,
    [2] = (void *)gm_release,
    [18] = (void *)gm_get_path,
    [19] = (void *)gm_is_avail,
};

typedef struct {
    void **vtbl;
    LONG refs;
    BOOL is_known_exe;
    GuestName *name;
    GuestMod *mod;
    WCHAR manifest[MAX_PATH];
} GuestAsm;

static HRESULT WINAPI ga_qi(void *self, const GUID *riid, void **out) {
    (void)riid;
    if (!out) return E_POINTER;
    *out = self;
    ((GuestAsm *)self)->refs++;
    return S_OK;
}
static ULONG WINAPI ga_addref(void *self) { return (ULONG)++((GuestAsm *)self)->refs; }
static ULONG WINAPI ga_release(void *self) { return (ULONG)--((GuestAsm *)self)->refs; }
static HRESULT WINAPI ga_get_name_def(void *self, void **ppName) {
    GuestAsm *a = (GuestAsm *)self;
    a->name->refs++;
    *ppName = a->name;
    return S_OK;
}
static HRESULT WINAPI ga_get_next_mod(void *self, DWORD idx, void **ppMod) {
    GuestAsm *a = (GuestAsm *)self;
    if (idx > 0 || !a->mod) {
        *ppMod = NULL;
        return (HRESULT)0x80070103; // HRESULT_FROM_WIN32(ERROR_NO_MORE_ITEMS)
    }
    a->mod->refs++;
    *ppMod = a->mod;
    return S_OK;
}
static HRESULT WINAPI ga_get_manifest(void *self, LPWSTR buf, DWORD *pcch) {
    GuestAsm *a = (GuestAsm *)self;
    DWORD need = (DWORD)(wcslen(a->manifest) + 1);
    if (!pcch || !buf || *pcch < need) {
        if (pcch) *pcch = need;
        return (HRESULT)0x8007007a;
    }
    memcpy(buf, a->manifest, need * sizeof(WCHAR));
    *pcch = need;
    return S_OK;
}
static HRESULT WINAPI ga_get_location(void *self, DWORD *pdwLoc) {
    GuestAsm *a = (GuestAsm *)self;
    if (a->is_known_exe) return E_NOTIMPL;
    if (pdwLoc) *pdwLoc = 2;
    return S_OK;
}
static void *ga_vtbl[10] = {
    [0] = (void *)ga_qi,
    [1] = (void *)ga_addref,
    [2] = (void *)ga_release,
    [3] = (void *)ga_get_name_def,
    [5] = (void *)ga_get_next_mod,
    [7] = (void *)ga_get_manifest,
    [9] = (void *)ga_get_location,
};

static void to_file_url(LPCWSTR win_path, WCHAR *out, size_t cap) {
    size_t j = 0;
    const WCHAR *pfx = L"file:///";
    while (*pfx && j + 1 < cap) out[j++] = *pfx++;
    for (size_t i = 0; win_path[i] && j + 1 < cap; i++) {
        out[j++] = (win_path[i] == L'\\') ? L'/' : win_path[i];
    }
    out[j] = 0;
}

int main(void) {
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    HMODULE fus = LoadLibraryW(L"fusion.dll");
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    CHECK(shim && core && fus && oleaut);

    runtime_open_fn rt_open = (runtime_open_fn)(void *)GetProcAddress(shim, "RuntimeOpenImage");
    runtime_os_fn rt_os = (runtime_os_fn)(void *)GetProcAddress(shim, "RuntimeOSHandle");
    runtime_rel_fn rt_rel = (runtime_rel_fn)(void *)GetProcAddress(shim, "RuntimeReleaseHandle");
    post_error_fn post_err = (post_error_fn)(void *)GetProcAddress(shim, "PostError");
    post_error_fn post_err_ord = (post_error_fn)(void *)GetProcAddress(shim, (LPCSTR)(uintptr_t)18);
    get_real_proc_fn get_real = (get_real_proc_fn)(void *)GetProcAddress(shim, "GetRealProcAddress");

    post_error_va_fn post_err_va = (post_error_va_fn)(void *)GetProcAddress(core, "PostErrorVA");
    dll_gco_fn dll_gco = (dll_gco_fn)(void *)GetProcAddress(core, "DllGetClassObjectInternal");
    get_hist_dir_fn get_hist = (get_hist_dir_fn)(void *)GetProcAddress(core, "GetHistoryFileDirectory");
    copy_pdbs_fn copy_pdbs = (copy_pdbs_fn)(void *)GetProcAddress(core, "CopyPDBs");
    prebind_fn prebind = (prebind_fn)(void *)GetProcAddress(core, "PreBindAssembly");
    prebind_ex_fn prebind_ex = (prebind_ex_fn)(void *)GetProcAddress(core, "PreBindAssemblyEx");
    create_app_ctx_fn create_ctx = (create_app_ctx_fn)(void *)GetProcAddress(core, "CreateApplicationContext");
    create_asm_name_fn create_name = (create_asm_name_fn)(void *)GetProcAddress(fus, "CreateAssemblyNameObject");

    set_err_info_fn set_err_info = (set_err_info_fn)(void *)GetProcAddress(oleaut, "SetErrorInfo");
    get_err_info_fn get_err_info = (get_err_info_fn)(void *)GetProcAddress(oleaut, "GetErrorInfo");
    sys_free_str_fn sys_free_str = (sys_free_str_fn)(void *)GetProcAddress(oleaut, "SysFreeString");

    CHECK(rt_open && rt_os && rt_rel && post_err && post_err_ord && get_real);
    CHECK(post_err_va && dll_gco && get_hist);
    CHECK(copy_pdbs && prebind && prebind_ex && create_ctx && create_name);
    CHECK(set_err_info && get_err_info && sys_free_str);

    // Export boundary checks.
    CHECK(post_err == post_err_ord);
    CHECK(!GetProcAddress(core, "RuntimeOpenImage"));
    CHECK(!GetProcAddress(shim, "DllGetClassObjectInternal"));
    void *real_fn = NULL;
    CHECK(get_real("PreBindAssemblyEx", &real_fn) == S_OK && real_fn != NULL);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);

    // -----------------------------------------------------------------------
    // 1. mscoree.dll!RuntimeOpenImage / RuntimeOSHandle / RuntimeReleaseHandle
    // -----------------------------------------------------------------------
    WCHAR pe_path[MAX_PATH], bad_path[MAX_PATH], miss_path[MAX_PATH];
    swprintf(pe_path, MAX_PATH, L"%lszero_clrleg_probe.dll", temp_dir);
    swprintf(bad_path, MAX_PATH, L"%lszero_clrleg_bad.bin", temp_dir);
    swprintf(miss_path, MAX_PATH, L"%lszero_clrleg_missing.dll", temp_dir);
    CHECK(write_file_bytes(pe_path, probe_image, sizeof(probe_image)));
    CHECK(write_file_bytes(bad_path, "not-a-pe", 8));

    CHECK(rt_open(pe_path, NULL) == E_POINTER);
    BYTE h_raw[10];
    memset(h_raw, 0xa5, sizeof(h_raw));
    void **u_hcor = (void **)(h_raw + 1);
    CHECK(rt_open(NULL, u_hcor) == E_POINTER);
    CHECK(rt_open(miss_path, u_hcor) == (HRESULT)0x80070002);
    CHECK(rt_open(bad_path, u_hcor) == (HRESULT)0x8007000b);
    CHECK(rt_open(pe_path, u_hcor) == S_OK);
    CHECK(h_raw[0] == 0xa5 && h_raw[9] == 0xa5);
    void *hcor = NULL;
    memcpy(&hcor, u_hcor, sizeof(hcor));
    CHECK(hcor != NULL);

    BYTE m_raw[10];
    memset(m_raw, 0x5a, sizeof(m_raw));
    HMODULE *u_mod = (HMODULE *)(m_raw + 1);
    CHECK(rt_os(NULL, u_mod) == E_POINTER);
    CHECK(rt_os(hcor, NULL) == E_POINTER);
    CHECK(rt_os(hcor, u_mod) == S_OK);
    CHECK(m_raw[0] == 0x5a && m_raw[9] == 0x5a);
    HMODULE base = NULL;
    memcpy(&base, u_mod, sizeof(base));
    CHECK(base != NULL && *(const WORD *)base == 0x5a4d); // "MZ"
    CHECK(memcmp(base, probe_image, sizeof(probe_image)) == 0);
    ((BYTE *)base)[0] = 0;

    CHECK(rt_rel(NULL) == S_OK);
    CHECK(rt_rel(hcor) == S_OK);
    CHECK(rt_rel(hcor) == E_INVALIDARG);
    CHECK(rt_os(hcor, u_mod) == (HRESULT)0x80070490);
    CHECK(rt_open(pe_path, &hcor) == S_OK);
    CHECK(rt_os(hcor, &base) == S_OK && *(const BYTE *)base == 'M');
    CHECK(rt_rel(hcor) == S_OK);
    DeleteFileW(pe_path);
    DeleteFileW(bad_path);

    // -----------------------------------------------------------------------
    // 2. mscoree.dll!PostError (@18) & mscorwks.dll!PostErrorVA
    // -----------------------------------------------------------------------
    typedef HRESULT (WINAPI *ei_get_str_fn)(void *, WCHAR **);
    typedef HRESULT (WINAPI *ei_get_ctx_fn)(void *, DWORD *);
    set_err_info(0, NULL);
    CHECK(post_err(S_OK) == S_OK);
    void *ei = NULL;
    CHECK(get_err_info(0, &ei) == S_FALSE && ei == NULL);

    CHECK(post_err((HRESULT)0x80131047) == (HRESULT)0x80131047);
    CHECK(get_err_info(0, &ei) == S_OK && ei != NULL);
    void **ei_vt = *(void ***)ei;
    WCHAR *desc = NULL, *help = NULL;
    DWORD ctx_id = 0;
    CHECK(((ei_get_str_fn)ei_vt[5])(ei, &desc) == S_OK && desc != NULL);
    CHECK(((ei_get_str_fn)ei_vt[6])(ei, &help) == S_OK && help != NULL);
    CHECK(((ei_get_ctx_fn)ei_vt[7])(ei, &ctx_id) == S_OK && ctx_id == 0x1047);
    CHECK(wcsstr(desc, L"assembly name") != NULL);
    CHECK(wcscmp(help, L"complib.hlp") == 0);
    sys_free_str(desc);
    sys_free_str(help);
    com_release(ei);

    CHECK(post_err_va((HRESULT)0x80139999, NULL) == (HRESULT)0x80139999);
    ei = NULL;
    CHECK(get_err_info(0, &ei) == S_OK && ei != NULL);
    desc = NULL;
    CHECK(((ei_get_str_fn)(*(void ***)ei)[5])(ei, &desc) == S_OK && desc != NULL);
    CHECK(wcscmp(desc, L"Common Language Runtime Internal error: 0x80139999") == 0);
    sys_free_str(desc);
    com_release(ei);

    // -----------------------------------------------------------------------
    // 3. mscorwks.dll!DllGetClassObjectInternal
    // -----------------------------------------------------------------------
    typedef HRESULT (WINAPI *cf_create_fn)(void *, void *, const GUID *, void **);
    typedef HRESULT (WINAPI *cf_lock_fn)(void *, BOOL);

    CHECK(dll_gco(&kCLSID_CorMetaDataDispenser, &kIID_IClassFactory, NULL) == E_POINTER);
    void *bad_cf = (void *)(uintptr_t)0xdead;
    CHECK(dll_gco(&kCLSID_Unknown, &kIID_IClassFactory, &bad_cf) == (HRESULT)0x80040111 && bad_cf == NULL);
    CHECK(dll_gco(&kCLSID_CorMetaDataDispenser, &kCLSID_Unknown, &bad_cf) == E_NOINTERFACE);

    BYTE cf_raw[10];
    memset(cf_raw, 0x33, sizeof(cf_raw));
    void **u_cf = (void **)(cf_raw + 1);
    CHECK(dll_gco(&kCLSID_CorMetaDataDispenser, &kIID_IClassFactory, u_cf) == S_OK);
    CHECK(cf_raw[0] == 0x33 && cf_raw[9] == 0x33);
    void *cf = NULL;
    memcpy(&cf, u_cf, sizeof(cf));
    CHECK(cf != NULL);
    void **cf_vt = *(void ***)cf;
    void *disp = NULL;
    CHECK(((cf_create_fn)cf_vt[3])(cf, cf, &kIID_IMetaDataDispenser, &disp) == (HRESULT)0x80040110);
    CHECK(((cf_create_fn)cf_vt[3])(cf, NULL, &kIID_IMetaDataDispenser, &disp) == S_OK && disp != NULL);
    CHECK(((cf_lock_fn)cf_vt[4])(cf, TRUE) == S_OK);
    CHECK(((cf_lock_fn)cf_vt[4])(cf, FALSE) == S_OK);
    com_release(disp);
    CHECK(com_release(cf) == 0);

    void *host_cf = NULL, *clr_host = NULL;
    CHECK(dll_gco(&kCLSID_CLRRuntimeHost, &kIID_IClassFactory, &host_cf) == S_OK && host_cf != NULL);
    CHECK(((cf_create_fn)(*(void ***)host_cf)[3])(host_cf, NULL, &kIID_ICLRRuntimeHost, &clr_host) == S_OK);
    CHECK(clr_host != NULL);
    CHECK(com_release(host_cf) == 0);

    // -----------------------------------------------------------------------
    // 4. mscorwks.dll!GetHistoryFileDirectory
    // -----------------------------------------------------------------------
    CHECK(get_hist(NULL, NULL) == E_INVALIDARG);
    DWORD nz = 8;
    CHECK(get_hist(NULL, &nz) == E_INVALIDARG);

    BYTE sz_raw[6];
    memset(sz_raw, 0x77, sizeof(sz_raw));
    DWORD *u_sz = (DWORD *)(sz_raw + 1);
    DWORD zero = 0;
    memcpy(u_sz, &zero, sizeof(DWORD));
    CHECK(get_hist(NULL, u_sz) == (HRESULT)0x8007007a);
    CHECK(sz_raw[0] == 0x77 && sz_raw[5] == 0x77);
    DWORD hist_need = 0;
    memcpy(&hist_need, u_sz, sizeof(DWORD));
    CHECK(hist_need > 18 && hist_need < MAX_PATH);
    WCHAR hist_dir[MAX_PATH] = {0};
    CHECK(get_hist(hist_dir, u_sz) == S_OK);
    CHECK(wcsstr(hist_dir, L"\\ApplicationHistory") != NULL);

    // -----------------------------------------------------------------------
    // 6. mscorwks.dll!CopyPDBs (guest COM callbacks + real PDB copies)
    // -----------------------------------------------------------------------
    WCHAR pdb_root[MAX_PATH], pdb_src[MAX_PATH], pdb_dst[MAX_PATH];
    WCHAR src_main[MAX_PATH], src_mod[MAX_PATH], dst_main[MAX_PATH], dst_mod[MAX_PATH];
    WCHAR src_dll[MAX_PATH], dst_dll[MAX_PATH], dst_netmod[MAX_PATH];
    swprintf(pdb_root, MAX_PATH, L"%lszero_clrleg_pdb", temp_dir);
    swprintf(pdb_src, MAX_PATH, L"%ls\\src", pdb_root);
    swprintf(pdb_dst, MAX_PATH, L"%ls\\dst", pdb_root);
    swprintf(src_main, MAX_PATH, L"%ls\\Demo.PDB", pdb_src);
    swprintf(src_mod, MAX_PATH, L"%ls\\ModA.PDB", pdb_src);
    swprintf(dst_main, MAX_PATH, L"%ls\\Demo.PDB", pdb_dst);
    swprintf(dst_mod, MAX_PATH, L"%ls\\ModA.PDB", pdb_dst);
    swprintf(src_dll, MAX_PATH, L"%ls\\Demo.dll", pdb_src);
    swprintf(dst_dll, MAX_PATH, L"%ls\\Demo.dll", pdb_dst);
    swprintf(dst_netmod, MAX_PATH, L"%ls\\ModA.netmodule", pdb_dst);
    CreateDirectoryW(pdb_root, NULL);
    CreateDirectoryW(pdb_src, NULL);
    CreateDirectoryW(pdb_dst, NULL);
    CHECK(write_file_bytes(src_main, "MAIN_PDB", 8));
    CHECK(write_file_bytes(src_mod, "MODA_PDB", 8));

    CHECK(copy_pdbs(NULL) == E_INVALIDARG);

    GuestName gname = { gn_vtbl, 1, {0} };
    to_file_url(src_dll, gname.codebase, 512);
    GuestMod gmod = { gm_vtbl, 1, {0} };
    wcscpy(gmod.mod_path, dst_netmod);
    GuestAsm gasm = { ga_vtbl, 1, TRUE, &gname, &gmod, {0} };
    wcscpy(gasm.manifest, dst_dll);
    CHECK(copy_pdbs(&gasm) == S_FALSE); // Known EXE

    gasm.is_known_exe = FALSE;
    wcscpy(gname.codebase, L"http://invalid.example/Demo.dll");
    CHECK(copy_pdbs(&gasm) == E_INVALIDARG);

    to_file_url(src_dll, gname.codebase, 512);
    CHECK(copy_pdbs(&gasm) == S_OK);
    CHECK(gname.refs == 1 && gmod.refs == 1);
    CHECK(read_file_exact(dst_main, "MAIN_PDB", 8));
    CHECK(read_file_exact(dst_mod, "MODA_PDB", 8));
    DeleteFileW(src_main); DeleteFileW(src_mod);
    DeleteFileW(dst_main); DeleteFileW(dst_mod);
    RemoveDirectoryW(pdb_src); RemoveDirectoryW(pdb_dst); RemoveDirectoryW(pdb_root);

    // -----------------------------------------------------------------------
    // 7. mscorwks.dll!PreBindAssembly & PreBindAssemblyEx
    // -----------------------------------------------------------------------
    WCHAR cfg_path[MAX_PATH];
    swprintf(cfg_path, MAX_PATH, L"%lszero_clrleg_app.config", temp_dir);
    static const char app_cfg[] =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n"
        "<configuration><runtime><assemblyBinding>\r\n"
        "  <dependentAssembly>\r\n"
        "    <assemblyIdentity name=\"Guest.Lib\" publicKeyToken=\"0123456789abcdef\" culture=\"neutral\" />\r\n"
        "    <bindingRedirect oldVersion=\"1.0.0.0-1.9.9.9\" newVersion=\"2.5.0.0\" />\r\n"
        "  </dependentAssembly>\r\n"
        "</assemblyBinding></runtime></configuration>\r\n";
    CHECK(write_file_bytes(cfg_path, app_cfg, (DWORD)(sizeof(app_cfg) - 1)));

    void *app_ctx = NULL;
    CHECK(create_ctx(NULL, &app_ctx) == S_OK && app_ctx != NULL);
    typedef HRESULT (WINAPI *ctx_set_fn)(void *, LPCWSTR, const void *, DWORD, DWORD);
    CHECK(((ctx_set_fn)(*(void ***)app_ctx)[5])(
        app_ctx, L"APP_CONFIG_FILE", cfg_path, (DWORD)((wcslen(cfg_path) + 1) * sizeof(WCHAR)), 0) == S_OK);

    void *strong_name = NULL, *weak_name = NULL, *partial_name = NULL;
    CHECK(create_name(&strong_name,
        L"Guest.Lib, Version=1.3.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef", 1, NULL) == S_OK);
    CHECK(create_name(&weak_name, L"Weak.Lib, Version=1.0.0.0, Culture=neutral", 1, NULL) == S_OK);
    CHECK(create_name(&partial_name, L"PartialOnly", 1, NULL) == S_OK);

    void *post = NULL;
    CHECK(prebind(NULL, strong_name, NULL, &post, NULL) == E_INVALIDARG);
    CHECK(prebind_ex(app_ctx, strong_name, NULL, NULL, &post, (void *)(uintptr_t)1) == E_INVALIDARG);
    CHECK(prebind(app_ctx, partial_name, NULL, &post, NULL) == E_INVALIDARG && post == NULL);

    BYTE pb_raw[10];
    memset(pb_raw, 0x66, sizeof(pb_raw));
    void **u_post = (void **)(pb_raw + 1);
    CHECK(prebind_ex(app_ctx, strong_name, NULL, L"v4.0.30319", u_post, NULL) == (HRESULT)0x80131040);
    CHECK(pb_raw[0] == 0x66 && pb_raw[9] == 0x66);
    memcpy(&post, u_post, sizeof(post));
    CHECK(post != NULL);
    typedef HRESULT (WINAPI *get_ver_fn)(void *, DWORD *, DWORD *);
    DWORD hi = 0, lo = 0;
    CHECK(((get_ver_fn)(*(void ***)post)[9])(post, &hi, &lo) == S_OK);
    CHECK(hi == 0x00020005 && lo == 0);
    com_release(post);

    post = NULL;
    CHECK(prebind(app_ctx, weak_name, NULL, &post, NULL) == S_OK && post != NULL);
    com_release(post);

    com_release(strong_name);
    com_release(weak_name);
    com_release(partial_name);
    com_release(app_ctx);
    DeleteFileW(cfg_path);

    puts("PASS zero_clrlegacy");
    return 0;
}
