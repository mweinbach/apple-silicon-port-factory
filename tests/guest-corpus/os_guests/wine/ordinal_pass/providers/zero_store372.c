// Dynamic Win64 guest test for mscorwks.dll!GetUserStoreInternal (IStore).
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *get_user_store_fn)(DWORD, HANDLE, const GUID *, void **);
typedef HRESULT (WINAPI *get_id_auth_fn)(void **);
typedef HRESULT (WINAPI *get_appid_auth_fn)(void **);
typedef void *(WINAPI *cotask_alloc_fn)(SIZE_T);
typedef void (WINAPI *cotask_free_fn)(void *);
typedef HRESULT (WINAPI *co_register_spy_fn)(void *);
typedef HRESULT (WINAPI *co_revoke_spy_fn)(void);

typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG (WINAPI *addref_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *text_to_id_fn)(void *, DWORD, LPCWSTR, void **);
typedef HRESULT (WINAPI *id_get_attr_fn)(void *, LPCWSTR, LPCWSTR, LPWSTR *);
typedef HRESULT (WINAPI *get_iface_fn)(void *, void **);

static const GUID kIID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IStream =
    {0x0000000c, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IMallocSpy =
    {0x0000001d, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IStore =
    {0xa5c62f6d, 0x5e3e, 0x4cd9, {0xb3, 0x45, 0x6b, 0x28, 0x1d, 0x7a, 0x1d, 0x1e}};
static const GUID kIID_IEnumSTORE_ASSEMBLY =
    {0xa5c637bf, 0x6eaa, 0x4e5f, {0xb5, 0x35, 0x55, 0x29, 0x96, 0x57, 0xe3, 0x3e}};
static const GUID kIID_IEnumSTORE_ASSEMBLY_FILE =
    {0xa5c6aaa3, 0x03e4, 0x478d, {0xb9, 0xf5, 0x2e, 0x45, 0x90, 0x8d, 0x5e, 0x4f}};
static const GUID kIID_IDefinitionIdentity =
    {0x587bf538, 0x4d90, 0x4a3c, {0x9e, 0xf1, 0x58, 0xa2, 0x00, 0xa8, 0xa9, 0xe7}};
static const GUID kIID_ICMS =
    {0xa504e5b0, 0x8ccf, 0x4cb4, {0x99, 0x02, 0xc9, 0xd1, 0xb9, 0xab, 0xd0, 0x33}};
static const GUID kIID_Bogus =
    {0x11223344, 0x5566, 0x7788, {0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00}};

// Verified Win64 ABI layouts (mscorwks.dll 0x37199e, 0x301e40, 0x3020d0, 0x2e4eb0, 0x2e59e0).
typedef struct {
    DWORD Operation;
    DWORD _pad;
    const void *Data;
} StoreTxnOp;

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    void *pApplication;
    void *pComponent;
    LPCWSTR pszManifestPath;
} StoreStageComponent;

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    void *pApplication;
    void *pComponent;
    LPCWSTR pszComponentRelativePath;
    LPCWSTR pszSourceFilePath;
} StoreStageComponentFile;

typedef struct {
    DWORD Status;
    DWORD _pad;
    void *DefinitionIdentity;
    LPWSTR ManifestPath;
    ULONGLONG AssemblySize;
    ULONGLONG ChangeId;
} StoreAssembly;

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    LPWSTR pszFileName;
    DWORD dwFileStatusFlags;
    DWORD _pad;
} StoreAssemblyFile;

typedef HRESULT (WINAPI *store_transact_fn)(void *, SIZE_T, const StoreTxnOp *, DWORD *, HRESULT *);
typedef HRESULT (WINAPI *store_bind_ref_fn)(void *, DWORD, void *, DWORD, void *const *, const GUID *, void **);
typedef HRESULT (WINAPI *store_calc_quota_fn)(void *, DWORD, SIZE_T, void *const *, const void *, ULONGLONG, SIZE_T *, ULONGLONG *, ULONGLONG *);
typedef HRESULT (WINAPI *store_bind_defs_fn)(void *, DWORD, SIZE_T, void *const *, DWORD, void *const *, void *);
typedef HRESULT (WINAPI *store_get_asm_info_fn)(void *, DWORD, void *, const GUID *, void **);
typedef HRESULT (WINAPI *store_enum_asm_fn)(void *, DWORD, void *, const GUID *, void **);
typedef HRESULT (WINAPI *store_enum_files_fn)(void *, DWORD, void *, const GUID *, void **);
typedef HRESULT (WINAPI *store_lock_path_fn)(void *, DWORD, void *, void **, LPWSTR *);
typedef HRESULT (WINAPI *store_release_path_fn)(void *, void *);
typedef HRESULT (WINAPI *store_query_change_id_fn)(void *, void *, ULONGLONG *);
typedef HRESULT (WINAPI *store_enum_subcat_fn)(void *, DWORD, void *, LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *store_get_dep_prop_fn)(void *, DWORD, void *, const void *, const GUID *, LPCWSTR, void *);
typedef HRESULT (WINAPI *store_enum_priv_fn)(void *, DWORD, void *, void *, const GUID *, void **);

typedef HRESULT (WINAPI *enum_asm_next_fn)(void *, DWORD, StoreAssembly *, DWORD *);
typedef HRESULT (WINAPI *enum_file_next_fn)(void *, DWORD, StoreAssemblyFile *, DWORD *);
typedef HRESULT (WINAPI *enum_skip_fn)(void *, DWORD);
typedef HRESULT (WINAPI *enum_reset_fn)(void *);
typedef HRESULT (WINAPI *enum_clone_fn)(void *, void **);

static cotask_alloc_fn g_cotask_alloc = NULL;

static ULONG com_release(void *p) {
    return ((release_fn)(*(void ***)p)[2])(p);
}

static ULONG com_addref(void *p) {
    return ((addref_fn)(*(void ***)p)[1])(p);
}

static HRESULT com_qi(void *p, const GUID *iid, void **out) {
    return ((qi_fn)(*(void ***)p)[0])(p, iid, out);
}

static BOOL write_file_bytes(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

// Guest-implemented IDefinitionIdentity callback object to verify validated COM reentry.
typedef struct {
    void **vtbl;
    ULONG refs;
    int get_attr_calls;
} GuestDefId;

static HRESULT WINAPI guest_defid_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IDefinitionIdentity, sizeof(GUID)) == 0) {
        ((GuestDefId *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI guest_defid_addref(void *self) {
    return ++((GuestDefId *)self)->refs;
}

static ULONG WINAPI guest_defid_release(void *self) {
    GuestDefId *obj = (GuestDefId *)self;
    if (obj->refs > 0) obj->refs--;
    return obj->refs;
}

static LPWSTR dup_cotask_w(LPCWSTR s) {
    SIZE_T bytes = (wcslen(s) + 1) * sizeof(WCHAR);
    LPWSTR p = (LPWSTR)g_cotask_alloc(bytes);
    if (p) memcpy(p, s, bytes);
    return p;
}

static void *retire_output;
static HRESULT WINAPI guest_defid_get_attr(void *self, LPCWSTR ns, LPCWSTR name, LPWSTR *out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (ns && ns[0] != 0) return S_OK;
    if (!name) return E_INVALIDARG;
    ((GuestDefId *)self)->get_attr_calls++;
    if (retire_output) {
        if (!HeapFree(GetProcessHeap(), 0, retire_output)) return E_FAIL;
        retire_output = NULL;
    }
    if (_wcsicmp(name, L"Name") == 0) {
        *out = dup_cotask_w(L"StoreGuest372");
    } else if (_wcsicmp(name, L"Version") == 0) {
        *out = dup_cotask_w(L"1.2.3.4");
    } else if (_wcsicmp(name, L"ProcessorArchitecture") == 0) {
        *out = dup_cotask_w(L"amd64");
    } else if (_wcsicmp(name, L"PublicKeyToken") == 0) {
        *out = dup_cotask_w(L"0123456789abcdef");
    } else if (_wcsicmp(name, L"Language") == 0) {
        *out = dup_cotask_w(L"neutral");
    }
    return S_OK;
}

static HRESULT WINAPI guest_defid_notimpl(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static void *g_guest_defid_vtbl[7] = {
    (void *)guest_defid_qi,
    (void *)guest_defid_addref,
    (void *)guest_defid_release,
    (void *)guest_defid_get_attr,
    (void *)guest_defid_notimpl,
    (void *)guest_defid_notimpl,
    (void *)guest_defid_notimpl,
};

// Guest IMallocSpy to exercise reentrant Skip, output retirement, and object
// release during IEnumSTORE_ASSEMBLY_FILE::Next CoTaskMemAlloc callbacks.
typedef struct {
    void **vtbl;
    ULONG refs;
    int mode;
    void *target;
    int triggered;
} GuestMallocSpy;

enum {
    SPY_MODE_NONE = 0,
    SPY_MODE_SKIP = 1,
    SPY_MODE_FREE_RGELT = 2,
    SPY_MODE_RELEASE_ENUM = 3,
};

static HRESULT WINAPI guest_spy_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IMallocSpy, sizeof(GUID)) == 0) {
        ((GuestMallocSpy *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI guest_spy_addref(void *self) {
    return ++((GuestMallocSpy *)self)->refs;
}

static ULONG WINAPI guest_spy_release(void *self) {
    GuestMallocSpy *spy = (GuestMallocSpy *)self;
    if (spy->refs > 0) spy->refs--;
    return spy->refs;
}

static SIZE_T WINAPI guest_spy_pre_alloc(void *self, SIZE_T cb) {
    GuestMallocSpy *spy = (GuestMallocSpy *)self;
    int mode = spy->mode;
    void *target = spy->target;
    if (mode != SPY_MODE_NONE) {
        spy->mode = SPY_MODE_NONE;
        spy->target = NULL;
        spy->triggered++;
        if (mode == SPY_MODE_SKIP) {
            ((enum_skip_fn)(*(void ***)target)[4])(target, 1);
        } else if (mode == SPY_MODE_FREE_RGELT) {
            HeapFree(GetProcessHeap(), 0, target);
        } else if (mode == SPY_MODE_RELEASE_ENUM) {
            com_release(target);
        }
    }
    return cb;
}

static void *WINAPI guest_spy_post_alloc(void *self, void *p) {
    (void)self;
    return p;
}

static void *WINAPI guest_spy_pre_ptr(void *self, void *p, BOOL spyed) {
    (void)self;
    (void)spyed;
    return p;
}

static void WINAPI guest_spy_post_free(void *self, BOOL spyed) {
    (void)self;
    (void)spyed;
}

static SIZE_T WINAPI guest_spy_pre_realloc(void *self, void *p, SIZE_T cb, void **pp_new, BOOL spyed) {
    (void)self;
    (void)spyed;
    if (pp_new) *pp_new = p;
    return cb;
}

static void *WINAPI guest_spy_post_realloc(void *self, void *p, BOOL spyed) {
    (void)self;
    (void)spyed;
    return p;
}

static SIZE_T WINAPI guest_spy_post_get_size(void *self, SIZE_T cb, BOOL spyed) {
    (void)self;
    (void)spyed;
    return cb;
}

static int WINAPI guest_spy_post_did_alloc(void *self, void *p, BOOL spyed, int actual) {
    (void)self;
    (void)p;
    (void)spyed;
    return actual;
}

static void WINAPI guest_spy_heap_min(void *self) {
    (void)self;
}

static void *g_guest_spy_vtbl[15] = {
    (void *)guest_spy_qi,
    (void *)guest_spy_addref,
    (void *)guest_spy_release,
    (void *)guest_spy_pre_alloc,
    (void *)guest_spy_post_alloc,
    (void *)guest_spy_pre_ptr,
    (void *)guest_spy_post_free,
    (void *)guest_spy_pre_realloc,
    (void *)guest_spy_post_realloc,
    (void *)guest_spy_pre_ptr,
    (void *)guest_spy_post_get_size,
    (void *)guest_spy_pre_ptr,
    (void *)guest_spy_post_did_alloc,
    (void *)guest_spy_heap_min,
    (void *)guest_spy_heap_min,
};

int main(void) {
    CHECK(sizeof(StoreTxnOp) == 16);
    CHECK(sizeof(StoreStageComponent) == 32);
    CHECK(sizeof(StoreStageComponentFile) == 40);
    CHECK(sizeof(StoreAssembly) == 40);
    CHECK(sizeof(StoreAssemblyFile) == 24);

    HMODULE wks = LoadLibraryW(L"mscorwks.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(wks && is_port_builtin(wks) && ole);

    get_user_store_fn p_get_user_store = (get_user_store_fn)(void *)GetProcAddress(wks, "GetUserStoreInternal");
    get_id_auth_fn p_get_id_auth = (get_id_auth_fn)(void *)GetProcAddress(wks, "GetIdentityAuthority");
    get_appid_auth_fn p_get_appid_auth = (get_appid_auth_fn)(void *)GetProcAddress(wks, "GetAppIdAuthority");
    g_cotask_alloc = (cotask_alloc_fn)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    cotask_free_fn p_cotask_free = (cotask_free_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");
    co_register_spy_fn p_reg_spy = (co_register_spy_fn)(void *)GetProcAddress(ole, "CoRegisterMallocSpy");
    co_revoke_spy_fn p_rev_spy = (co_revoke_spy_fn)(void *)GetProcAddress(ole, "CoRevokeMallocSpy");
    CHECK(p_get_user_store && p_get_id_auth && p_get_appid_auth && g_cotask_alloc && p_cotask_free && p_reg_spy && p_rev_spy);

    // 1. Entrypoint parameter validation & guard pages.
    void *out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_user_store(1, NULL, &kIID_IStore, &out) == E_INVALIDARG);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_user_store(0, (HANDLE)(uintptr_t)0x4, &kIID_IStore, &out) == E_NOTIMPL);
    CHECK(out == NULL);

    CHECK(p_get_user_store(0, NULL, &kIID_IStore, NULL) == E_POINTER);

    out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_user_store(0, NULL, NULL, &out) == E_POINTER);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_user_store(0, NULL, &kIID_Bogus, &out) == E_NOINTERFACE);
    CHECK(out == NULL);

    // Guard page checks on riid and ppv.
    BYTE *guard = (BYTE *)VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(guard != NULL);
    CHECK(p_get_user_store(0, NULL, (const GUID *)guard, &out) == E_POINTER);
    CHECK(p_get_user_store(0, NULL, &kIID_IStore, (void **)guard) == E_POINTER);

    // Aliasing check: riid == ppv.
    union {
        GUID g;
        void *p;
    } alias;
    alias.g = kIID_IStore;
    CHECK(p_get_user_store(0, NULL, &alias.g, &alias.p) == S_OK && alias.p != NULL);
    CHECK(com_release(alias.p) == 0);

    // Open IStore and verify QI/AddRef/Release.
    void *store = NULL;
    CHECK(p_get_user_store(0, NULL, &kIID_IStore, &store) == S_OK && store != NULL);
    void *unk = NULL;
    CHECK(com_qi(store, &kIID_IUnknown, &unk) == S_OK && unk == store);
    CHECK(com_addref(store) == 3);
    CHECK(com_release(unk) == 2);
    CHECK(com_release(store) == 1);
    void *bad_qi = (void *)(uintptr_t)1;
    CHECK(com_qi(store, &kIID_Bogus, &bad_qi) == E_NOINTERFACE && bad_qi == NULL);

    void **svt = *(void ***)store;

    // 2. Prepare actual guest local files under %TEMP%.
    WCHAR temp_dir[MAX_PATH] = {0};
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    WCHAR work_dir[MAX_PATH] = {0};
    swprintf(work_dir, MAX_PATH, L"%lsstore372_%lu", temp_dir, (unsigned long)GetCurrentProcessId());
    CreateDirectoryW(work_dir, NULL);

    WCHAR manifest_path[MAX_PATH] = {0};
    WCHAR payload_path[MAX_PATH] = {0};
    WCHAR bad_manifest_path[MAX_PATH] = {0};
    WCHAR rollback_manifest_path[MAX_PATH] = {0};
    WCHAR custom_manifest_path[MAX_PATH] = {0};
    swprintf(manifest_path, MAX_PATH, L"%ls\\StoreGuest372.manifest", work_dir);
    swprintf(payload_path, MAX_PATH, L"%ls\\payload.dll", work_dir);
    swprintf(bad_manifest_path, MAX_PATH, L"%ls\\bad.manifest", work_dir);
    swprintf(rollback_manifest_path, MAX_PATH, L"%ls\\RollbackApp372.manifest", work_dir);
    swprintf(custom_manifest_path, MAX_PATH, L"%ls\\CustomGuest372.manifest", work_dir);

    const char *xml_v1 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n"
        "<assembly manifestVersion=\"1.0\" xmlns=\"urn:schemas-microsoft-com:asm.v1\">\r\n"
        "  <assemblyIdentity name=\"StoreGuest372\" version=\"1.2.3.4\" processorArchitecture=\"amd64\" publicKeyToken=\"0123456789abcdef\" language=\"neutral\" />\r\n"
        "  <file name=\"payload.dll\" size=\"16\" hashalg=\"SHA1\" />\r\n"
        "  <file name=\"optional.dat\" size=\"8\" hashalg=\"SHA1\" />\r\n"
        "</assembly>\r\n";
    const char *xml_v2 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n"
        "<assembly manifestVersion=\"1.0\" xmlns=\"urn:schemas-microsoft-com:asm.v1\">\r\n"
        "  <assemblyIdentity name=\"StoreGuest372\" version=\"1.2.3.4\" processorArchitecture=\"amd64\" publicKeyToken=\"0123456789abcdef\" language=\"neutral\" />\r\n"
        "  <file name=\"payload.dll\" size=\"16\" hashalg=\"SHA1\" />\r\n"
        "  <file name=\"optional.dat\" size=\"8\" hashalg=\"SHA1\" />\r\n"
        "  <!-- v2 refresh -->\r\n"
        "</assembly>\r\n";
    const char *xml_rollback =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n"
        "<assembly manifestVersion=\"1.0\">\r\n"
        "  <assemblyIdentity name=\"RollbackApp372\" version=\"9.0.0.0\" processorArchitecture=\"amd64\" publicKeyToken=\"0123456789abcdef\" language=\"neutral\" />\r\n"
        "</assembly>\r\n";
    const char *xml_custom =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n"
        "<assembly manifestVersion=\"1.0\">\r\n"
        "  <assemblyIdentity name=\"CustomGuest372\" version=\"2.0.0.0\" custom=\"guestExtra\" />\r\n"
        "  <file name=\"custom.bin\" size=\"4\" hashalg=\"SHA1\" />\r\n"
        "</assembly>\r\n";
    const char *xml_bad = "<assembly><unclosed>";
    const char *payload_data = "GUEST_PAYLOAD_16";

    CHECK(write_file_bytes(manifest_path, xml_v1, (DWORD)strlen(xml_v1)));
    CHECK(write_file_bytes(payload_path, payload_data, (DWORD)strlen(payload_data)));
    CHECK(write_file_bytes(bad_manifest_path, xml_bad, (DWORD)strlen(xml_bad)));
    CHECK(write_file_bytes(rollback_manifest_path, xml_rollback, (DWORD)strlen(xml_rollback)));
    CHECK(write_file_bytes(custom_manifest_path, xml_custom, (DWORD)strlen(xml_custom)));

    // 3. Build identities using mscorwks GetIdentityAuthority / GetAppIdAuthority.
    void *id_auth = NULL;
    void *appid_auth = NULL;
    CHECK(p_get_id_auth(&id_auth) == S_OK && id_auth != NULL);
    CHECK(p_get_appid_auth(&appid_auth) == S_OK && appid_auth != NULL);

    LPCWSTR id_text = L"StoreGuest372, Version=1.2.3.4, ProcessorArchitecture=amd64, PublicKeyToken=0123456789abcdef, Language=neutral";
    LPCWSTR other_id_text = L"OtherGuest372, Version=1.0.0.0, ProcessorArchitecture=amd64, PublicKeyToken=0123456789abcdef, Language=neutral";
    LPCWSTR rollback_id_text = L"RollbackApp372, Version=9.0.0.0, ProcessorArchitecture=amd64, PublicKeyToken=0123456789abcdef, Language=neutral";

    void *app_id = NULL;
    void *rollback_app_id = NULL;
    void *empty_app_id = NULL;
    void *custom_app_id = NULL;
    void *def_id = NULL;
    void *other_def_id = NULL;
    void *rollback_def_id = NULL;
    void *ref_id = NULL;
    void *custom_ref_id = NULL;
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, id_text, &app_id) == S_OK && app_id);
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, rollback_id_text, &rollback_app_id) == S_OK && rollback_app_id);
    CHECK(((get_iface_fn)(*(void ***)appid_auth)[17])(appid_auth, &empty_app_id) == S_OK && empty_app_id);
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, L"CustomGuest372, Version=2.0.0.0, Custom=guestExtra", &custom_app_id) == S_OK && custom_app_id);
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[3])(id_auth, 0, id_text, &def_id) == S_OK && def_id);
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[3])(id_auth, 0, other_id_text, &other_def_id) == S_OK && other_def_id);
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[3])(id_auth, 0, rollback_id_text, &rollback_def_id) == S_OK && rollback_def_id);
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[4])(id_auth, 0, L"StoreGuest372, ProcessorArchitecture=amd64", &ref_id) == S_OK && ref_id);
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[4])(id_auth, 0, L"CustomGuest372", &custom_ref_id) == S_OK && custom_ref_id);

    // 4. Transact: stage component + stage component file.
    StoreStageComponent stage_comp = {
        sizeof(StoreStageComponent), 0, app_id, def_id, manifest_path
    };
    StoreStageComponentFile stage_file = {
        sizeof(StoreStageComponentFile), 0, app_id, def_id, L"payload.dll", payload_path
    };
    StoreTxnOp ops[2] = {
        { 20, 0, &stage_comp },
        { 23, 0, &stage_file },
    };
    DWORD disps[2] = { 99, 99 };
    HRESULT results[2] = { E_FAIL, E_FAIL };

    // Transact parameter checks (including aliased outputs on rgOperations == NULL).
    CHECK(((store_transact_fn)svt[3])(store, 0, ops, disps, results) == E_INVALIDARG);
    CHECK(((store_transact_fn)svt[3])(store, 1, NULL, disps, results) == E_POINTER);
    CHECK(disps[0] == 0 && results[0] == S_FALSE);
    DWORD aliased_out[1] = { 0x55555555u };
    CHECK(((store_transact_fn)svt[3])(store, 1, NULL, aliased_out, (HRESULT *)aliased_out) == E_POINTER);
    CHECK(aliased_out[0] == 0x55555555u);
    CHECK(((store_transact_fn)svt[3])(store, 1, ops, NULL, results) == E_POINTER);
    CHECK(((store_transact_fn)svt[3])(store, 1, ops, disps, NULL) == E_POINTER);
    CHECK(((store_transact_fn)svt[3])(store, 1, (const StoreTxnOp *)guard, disps, results) == E_POINTER);

    // The identity callback retires one output while both operations are
    // being prepared. Neither a component nor a successful result may leak.
    GuestDefId guest_id = { g_guest_defid_vtbl, 1, 0 };
    retire_output = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(retire_output != NULL);
    StoreStageComponent through_callback = {
        sizeof(StoreStageComponent), 0, app_id, &guest_id, manifest_path
    };
    StoreTxnOp retired_ops[] = { {20, 0, &through_callback}, {23, 0, &stage_file} };
    CHECK(((store_transact_fn)svt[3])(store, 2, retired_ops,
          (DWORD *)((BYTE *)retire_output + 3), results) == E_POINTER);
    CHECK(!retire_output && guest_id.refs == 1 && results[0] == S_FALSE && results[1] == S_FALSE);
    void *discarded = NULL;
    CHECK(((store_get_asm_info_fn)svt[7])(store, 0, def_id, &kIID_ICMS, &discarded) == (HRESULT)0x800736b3);
    CHECK(discarded == NULL);

    // Stage both operations.
    CHECK(((store_transact_fn)svt[3])(store, 2, ops, disps, results) == S_OK);
    CHECK(disps[0] == 1 && disps[1] == 1);
    CHECK(results[0] == S_OK && results[1] == S_OK);

    // Re-stage identical -> ALREADY_INSTALLED (3).
    CHECK(((store_transact_fn)svt[3])(store, 2, ops, disps, results) == S_OK);
    CHECK(disps[0] == 3 && disps[1] == 3);
    CHECK(results[0] == S_OK && results[1] == S_OK);

    // Refresh manifest -> REFRESHED (2).
    CHECK(write_file_bytes(manifest_path, xml_v2, (DWORD)strlen(xml_v2)));
    CHECK(((store_transact_fn)svt[3])(store, 1, ops, disps, results) == S_OK);
    CHECK(disps[0] == 2 && results[0] == S_OK);

    // Delete temporary staging files to prove store retained staged snapshot.
    CHECK(DeleteFileW(manifest_path));
    CHECK(DeleteFileW(payload_path));

    // 5. Open a second IStore handle and consume via GetAssemblyInformation.
    void *store2 = NULL;
    CHECK(p_get_user_store(0, NULL, &kIID_IStore, &store2) == S_OK && store2 != NULL);
    void **svt2 = *(void ***)store2;

    void *cms = NULL;
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, def_id, &kIID_ICMS, &cms) == S_OK && cms != NULL);
    void *cms_id = NULL;
    CHECK(((get_iface_fn)(*(void ***)cms)[3])(cms, &cms_id) == S_OK && cms_id != NULL);
    LPWSTR attr = NULL;
    CHECK(((id_get_attr_fn)(*(void ***)cms_id)[3])(cms_id, NULL, L"Name", &attr) == S_OK && attr != NULL);
    CHECK(wcscmp(attr, L"StoreGuest372") == 0);
    p_cotask_free(attr);
    attr = NULL;
    CHECK(((id_get_attr_fn)(*(void ***)cms_id)[3])(cms_id, NULL, L"Version", &attr) == S_OK && attr != NULL);
    CHECK(wcscmp(attr, L"1.2.3.4") == 0);
    p_cotask_free(attr);
    attr = NULL;
    CHECK(((id_get_attr_fn)(*(void ***)cms_id)[3])(cms_id, NULL, L"Language", &attr) == S_OK && attr != NULL);
    CHECK(wcscmp(attr, L"neutral") == 0);
    p_cotask_free(attr);
    com_release(cms_id);
    com_release(cms);

    // GetAssemblyInformation for IID_IDefinitionIdentity.
    void *info_def = NULL;
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, def_id, &kIID_IDefinitionIdentity, &info_def) == S_OK && info_def != NULL);
    attr = NULL;
    CHECK(((id_get_attr_fn)(*(void ***)info_def)[3])(info_def, NULL, L"PublicKeyToken", &attr) == S_OK && attr != NULL);
    CHECK(wcscmp(attr, L"0123456789abcdef") == 0);
    p_cotask_free(attr);
    com_release(info_def);

    // GetAssemblyInformation negative cases.
    void *tmp_out = (void *)(uintptr_t)1;
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 1, def_id, &kIID_ICMS, &tmp_out) == E_INVALIDARG && tmp_out == NULL);
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, NULL, &kIID_ICMS, &tmp_out) == E_POINTER);
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, def_id, &kIID_Bogus, &tmp_out) == E_INVALIDARG);
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, other_def_id, &kIID_ICMS, &tmp_out) == (HRESULT)0x800736b3);

    // 6. Validated guest COM callback (guest-implemented IDefinitionIdentity).
    void *cb_cms = NULL;
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, &guest_id, &kIID_ICMS, &cb_cms) == S_OK && cb_cms != NULL);
    CHECK(guest_id.get_attr_calls >= 5);
    CHECK(guest_id.refs == 1);
    com_release(cb_cms);
    retire_output = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(retire_output != NULL);
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, &guest_id, &kIID_ICMS,
          (void **)((BYTE *)retire_output + 3)) == E_POINTER);
    CHECK(!retire_output && guest_id.refs == 1);

    // Corrupted / unmapped vtable COM pointer must be rejected safely.
    void *bad_vtbl_obj = guard;
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, &bad_vtbl_obj, &kIID_ICMS, &tmp_out) == E_POINTER);

    // 7. BindReferenceToAssembly (partial reference, dwFlags=1, and retail E_NOTIMPL for nonzero deploy slice / IStream).
    void *bound = NULL;
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 0, ref_id, 0, NULL, &kIID_IDefinitionIdentity, &bound) == S_OK && bound != NULL);
    com_release(bound);
    bound = NULL;
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 1, ref_id, 0, NULL, &kIID_ICMS, &bound) == S_OK && bound != NULL);
    com_release(bound);

    void *slice_hit[1] = { def_id };
    void *slice_miss[1] = { other_def_id };
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 0, ref_id, 1, NULL, &kIID_ICMS, &bound) == E_INVALIDARG);
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 0, ref_id, 1, (void *const *)guard, &kIID_ICMS, &bound) == E_POINTER);
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 1, ref_id, 1, slice_hit, &kIID_ICMS, &bound) == E_NOTIMPL);
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 0, ref_id, 1, slice_miss, &kIID_ICMS, &bound) == E_NOTIMPL);
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 2, ref_id, 0, NULL, &kIID_ICMS, &bound) == E_INVALIDARG);
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 0, ref_id, 0, NULL, &kIID_IStream, &bound) == E_NOTIMPL);
    CHECK(((store_bind_ref_fn)svt2[4])(store2, 0, ref_id, 0, NULL, &kIID_Bogus, &bound) == E_NOINTERFACE);

    // 8. EnumAssemblies (retail flag validation order + Next, Skip, Reset, Clone).
    void *enum_asm = NULL;
    CHECK(((store_enum_asm_fn)svt2[8])(store2, 8, ref_id, &kIID_Bogus, &enum_asm) == E_INVALIDARG);
    CHECK(((store_enum_asm_fn)svt2[8])(store2, 1, ref_id, &kIID_Bogus, &enum_asm) == E_NOINTERFACE);
    CHECK(((store_enum_asm_fn)svt2[8])(store2, 1, ref_id, &kIID_IEnumSTORE_ASSEMBLY, &enum_asm) == E_INVALIDARG);
    CHECK(((store_enum_asm_fn)svt2[8])(store2, 7, ref_id, &kIID_IEnumSTORE_ASSEMBLY, &enum_asm) == E_INVALIDARG);
    CHECK(((store_enum_asm_fn)svt2[8])(store2, 0, ref_id, &kIID_IEnumSTORE_ASSEMBLY, &enum_asm) == S_OK && enum_asm != NULL);
    void **eavt = *(void ***)enum_asm;
    StoreAssembly asm_row;
    memset(&asm_row, 0xaa, sizeof(asm_row));
    DWORD fetched = 99;
    CHECK(((enum_asm_next_fn)eavt[3])(enum_asm, 1, &asm_row, NULL) == E_POINTER);
    CHECK(((enum_asm_next_fn)eavt[3])(enum_asm, 1, &asm_row, &fetched) == S_OK && fetched == 1);
    CHECK(asm_row.Status == 0 && asm_row.DefinitionIdentity != NULL && asm_row.ManifestPath == NULL);
    com_release(asm_row.DefinitionIdentity);
    CHECK(((enum_asm_next_fn)eavt[3])(enum_asm, 1, &asm_row, &fetched) == S_FALSE && fetched == 0);
    CHECK(((enum_reset_fn)eavt[5])(enum_asm) == S_OK);
    void *enum_asm_clone = NULL;
    CHECK(((enum_clone_fn)eavt[6])(enum_asm, &enum_asm_clone) == S_OK && enum_asm_clone != NULL);
    CHECK(((enum_skip_fn)eavt[4])(enum_asm, 1) == S_OK);
    CHECK(((enum_skip_fn)eavt[4])(enum_asm, 1) == S_FALSE);
    CHECK(((enum_asm_next_fn)(*(void ***)enum_asm_clone)[3])(enum_asm_clone, 1, &asm_row, &fetched) == S_OK && fetched == 1);
    com_release(asm_row.DefinitionIdentity);
    com_release(enum_asm_clone);
    com_release(enum_asm);

    // 9. EnumFiles (retail truth table: 0=empty, 1=installed, 2/3=all; absent=S_OK empty) + IMallocSpy reentry.
    void *enum_files = NULL;
    StoreAssemblyFile frows[2];

    CHECK(((store_enum_files_fn)svt2[9])(store2, 0, def_id, &kIID_IEnumSTORE_ASSEMBLY_FILE, &enum_files) == S_OK && enum_files != NULL);
    memset(frows, 0, sizeof(frows));
    fetched = 99;
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, frows, &fetched) == S_FALSE && fetched == 0);
    com_release(enum_files);

    CHECK(((store_enum_files_fn)svt2[9])(store2, 1, def_id, &kIID_IEnumSTORE_ASSEMBLY_FILE, &enum_files) == S_OK && enum_files != NULL);
    memset(frows, 0, sizeof(frows));
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, frows, &fetched) == S_FALSE && fetched == 1);
    CHECK(frows[0].cbSize == sizeof(StoreAssemblyFile) && frows[0].dwFileStatusFlags == 1);
    CHECK(frows[0].pszFileName && wcscmp(frows[0].pszFileName, L"payload.dll") == 0);
    p_cotask_free(frows[0].pszFileName);
    com_release(enum_files);

    CHECK(((store_enum_files_fn)svt2[9])(store2, 2, def_id, &kIID_IEnumSTORE_ASSEMBLY_FILE, &enum_files) == S_OK && enum_files != NULL);
    memset(frows, 0, sizeof(frows));
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, frows, &fetched) == S_OK && fetched == 2);
    CHECK(frows[0].cbSize == sizeof(StoreAssemblyFile) && frows[0].dwFileStatusFlags == 0);
    CHECK(frows[0].pszFileName && wcscmp(frows[0].pszFileName, L"optional.dat") == 0);
    CHECK(frows[1].cbSize == sizeof(StoreAssemblyFile) && frows[1].dwFileStatusFlags == 1);
    CHECK(frows[1].pszFileName && wcscmp(frows[1].pszFileName, L"payload.dll") == 0);
    p_cotask_free(frows[0].pszFileName);
    p_cotask_free(frows[1].pszFileName);
    com_release(enum_files);

    CHECK(((store_enum_files_fn)svt2[9])(store2, 3, def_id, &kIID_IEnumSTORE_ASSEMBLY_FILE, &enum_files) == S_OK && enum_files != NULL);
    memset(frows, 0, sizeof(frows));
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, frows, &fetched) == S_OK && fetched == 2);
    CHECK(frows[0].pszFileName && wcscmp(frows[0].pszFileName, L"optional.dat") == 0 && frows[0].dwFileStatusFlags == 0);
    CHECK(frows[1].pszFileName && wcscmp(frows[1].pszFileName, L"payload.dll") == 0 && frows[1].dwFileStatusFlags == 1);
    p_cotask_free(frows[0].pszFileName);
    p_cotask_free(frows[1].pszFileName);

    // IMallocSpy reentry during IEnumSTORE_ASSEMBLY_FILE::Next (Skip, HeapFree rgelt, Release this).
    GuestMallocSpy spy = { g_guest_spy_vtbl, 1, SPY_MODE_NONE, NULL, 0 };
    CHECK(p_reg_spy(&spy) == S_OK);
    CHECK(((enum_reset_fn)(*(void ***)enum_files)[5])(enum_files) == S_OK);
    spy.mode = SPY_MODE_SKIP;
    spy.target = enum_files;
    memset(frows, 0, sizeof(frows));
    fetched = 99;
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, frows, &fetched) == S_FALSE && fetched == 1);
    CHECK(spy.triggered == 1 && frows[0].pszFileName && wcscmp(frows[0].pszFileName, L"payload.dll") == 0);
    p_cotask_free(frows[0].pszFileName);

    CHECK(((enum_reset_fn)(*(void ***)enum_files)[5])(enum_files) == S_OK);
    StoreAssemblyFile *heap_frows = (StoreAssemblyFile *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(frows));
    CHECK(heap_frows != NULL);
    spy.mode = SPY_MODE_FREE_RGELT;
    spy.target = heap_frows;
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, heap_frows, &fetched) == E_POINTER);
    CHECK(spy.triggered == 2);

    void *enum_files_ephemeral = NULL;
    CHECK(((enum_clone_fn)(*(void ***)enum_files)[6])(enum_files, &enum_files_ephemeral) == S_OK && enum_files_ephemeral != NULL);
    spy.mode = SPY_MODE_RELEASE_ENUM;
    spy.target = enum_files_ephemeral;
    CHECK(((enum_file_next_fn)(*(void ***)enum_files_ephemeral)[3])(enum_files_ephemeral, 2, frows, &fetched) == E_INVALIDARG);
    CHECK(spy.triggered == 3);
    CHECK(p_rev_spy() == S_OK && spy.refs == 1);
    com_release(enum_files);

    // Absent assembly returns S_OK with empty enumerator; invalid flag bit returns E_INVALIDARG.
    enum_files = NULL;
    CHECK(((store_enum_files_fn)svt2[9])(store2, 3, other_def_id, &kIID_IEnumSTORE_ASSEMBLY_FILE, &enum_files) == S_OK && enum_files != NULL);
    fetched = 99;
    CHECK(((enum_file_next_fn)(*(void ***)enum_files)[3])(enum_files, 2, frows, &fetched) == S_FALSE && fetched == 0);
    com_release(enum_files);
    CHECK(((store_enum_files_fn)svt2[9])(store2, 4, def_id, &kIID_IEnumSTORE_ASSEMBLY_FILE, &enum_files) == E_INVALIDARG);

    // 10. Transactional rollback, NULL pComponent resolution, custom attribute round-trip, and unsupported ops.
    StoreStageComponent stage_rb = {
        sizeof(StoreStageComponent), 0, rollback_app_id, NULL, rollback_manifest_path
    };
    StoreStageComponent stage_bad = {
        sizeof(StoreStageComponent), 0, app_id, NULL, bad_manifest_path
    };
    StoreTxnOp rb_ops[2] = {
        { 20, 0, &stage_rb },
        { 20, 0, &stage_bad },
    };
    CHECK(((store_transact_fn)svt[3])(store, 2, rb_ops, disps, results) == (HRESULT)0x800736b6);
    CHECK(disps[0] == 0 && disps[1] == 0);
    CHECK(results[0] == S_FALSE && results[1] == (HRESULT)0x800736b6);
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, rollback_def_id, &kIID_ICMS, &tmp_out) == (HRESULT)0x800736b3);

    // NULL pComponent with mismatched pApplication or empty pApplication returns E_INVALIDARG.
    StoreStageComponent stage_null_mismatch = {
        sizeof(StoreStageComponent), 0, app_id, NULL, rollback_manifest_path
    };
    StoreTxnOp null_mismatch_op = { 20, 0, &stage_null_mismatch };
    CHECK(((store_transact_fn)svt[3])(store, 1, &null_mismatch_op, disps, results) == E_INVALIDARG);

    StoreStageComponent stage_empty_app = {
        sizeof(StoreStageComponent), 0, empty_app_id, NULL, rollback_manifest_path
    };
    StoreTxnOp empty_app_op = { 20, 0, &stage_empty_app };
    CHECK(((store_transact_fn)svt[3])(store, 1, &empty_app_op, disps, results) == E_INVALIDARG);

    // Explicit identity mismatch between pComponent and manifest assemblyIdentity returns E_INVALIDARG.
    StoreStageComponent stage_mismatch = {
        sizeof(StoreStageComponent), 0, app_id, other_def_id, rollback_manifest_path
    };
    StoreTxnOp mismatch_op = { 20, 0, &stage_mismatch };
    CHECK(((store_transact_fn)svt[3])(store, 1, &mismatch_op, disps, results) == E_INVALIDARG);

    // Non-standard <assemblyIdentity> attribute round-trips through EnumAssemblies -> GetAssemblyInformation / EnumFiles.
    StoreStageComponent stage_custom = {
        sizeof(StoreStageComponent), 0, custom_app_id, NULL, custom_manifest_path
    };
    StoreTxnOp custom_op = { 20, 0, &stage_custom };
    CHECK(((store_transact_fn)svt[3])(store, 1, &custom_op, disps, results) == S_OK && disps[0] == 1);
    void *enum_custom = NULL;
    CHECK(((store_enum_asm_fn)svt2[8])(store2, 0, custom_ref_id, &kIID_IEnumSTORE_ASSEMBLY, &enum_custom) == S_OK && enum_custom != NULL);
    memset(&asm_row, 0, sizeof(asm_row));
    fetched = 0;
    CHECK(((enum_asm_next_fn)(*(void ***)enum_custom)[3])(enum_custom, 1, &asm_row, &fetched) == S_OK && fetched == 1 && asm_row.DefinitionIdentity != NULL);
    void *custom_cms = NULL;
    CHECK(((store_get_asm_info_fn)svt2[7])(store2, 0, asm_row.DefinitionIdentity, &kIID_ICMS, &custom_cms) == S_OK && custom_cms != NULL);
    com_release(custom_cms);
    void *custom_files = NULL;
    CHECK(((store_enum_files_fn)svt2[9])(store2, 2, asm_row.DefinitionIdentity, &kIID_IEnumSTORE_ASSEMBLY_FILE, &custom_files) == S_OK && custom_files != NULL);
    memset(frows, 0, sizeof(frows));
    fetched = 0;
    CHECK(((enum_file_next_fn)(*(void ***)custom_files)[3])(custom_files, 1, frows, &fetched) == S_OK && fetched == 1);
    CHECK(frows[0].pszFileName && wcscmp(frows[0].pszFileName, L"custom.bin") == 0);
    p_cotask_free(frows[0].pszFileName);
    com_release(custom_files);
    com_release(asm_row.DefinitionIdentity);
    com_release(enum_custom);

    // Unsupported and invalid txn operations.
    StoreTxnOp unsup_op = { 21, 0, NULL };
    CHECK(((store_transact_fn)svt[3])(store, 1, &unsup_op, disps, results) == E_NOTIMPL);
    StoreTxnOp inv_op = { 99, 0, NULL };
    CHECK(((store_transact_fn)svt[3])(store, 1, &inv_op, disps, results) == (HRESULT)0x8007054f);
    CHECK(disps[0] == 0 && results[0] == S_FALSE);

    // 11. Unimplemented IStore vtable slots return E_NOTIMPL cleanly (verified 23-slot ABI).
    SIZE_T delim = 9;
    ULONGLONG shared_sz = 9, non_shared_sz = 9, change_id = 9;
    void *cookie = (void *)(uintptr_t)1;
    LPWSTR path_out = (LPWSTR)(uintptr_t)1;
    CHECK(((store_calc_quota_fn)svt[5])(store, 0, 0, NULL, NULL, 0, &delim, &shared_sz, &non_shared_sz) == E_NOTIMPL);
    CHECK(delim == 0 && shared_sz == 0 && non_shared_sz == 0);
    CHECK(((store_bind_defs_fn)svt[6])(store, 0, 0, NULL, 0, NULL, NULL) == E_NOTIMPL);
    CHECK(((store_enum_asm_fn)svt[10])(store, 0, def_id, &kIID_Bogus, &tmp_out) == E_NOTIMPL);
    CHECK(((store_lock_path_fn)svt[11])(store, 0, def_id, &cookie, &path_out) == E_NOTIMPL && cookie == NULL && path_out == NULL);
    CHECK(((store_release_path_fn)svt[12])(store, NULL) == E_NOTIMPL);
    CHECK(((store_query_change_id_fn)svt[13])(store, def_id, &change_id) == E_NOTIMPL && change_id == 0);
    CHECK(((store_enum_asm_fn)svt[14])(store, 0, NULL, &kIID_Bogus, &tmp_out) == E_NOTIMPL);
    CHECK(((store_enum_subcat_fn)svt[15])(store, 0, def_id, NULL, &kIID_Bogus, &tmp_out) == E_NOTIMPL);
    CHECK(((store_enum_subcat_fn)svt[16])(store, 0, def_id, NULL, &kIID_Bogus, &tmp_out) == E_NOTIMPL);
    CHECK(((store_get_dep_prop_fn)svt[17])(store, 0, app_id, NULL, &kIID_Bogus, L"Prop", NULL) == E_NOTIMPL);
    CHECK(((store_lock_path_fn)svt[18])(store, 0, app_id, &cookie, &path_out) == E_NOTIMPL);
    CHECK(((store_release_path_fn)svt[19])(store, NULL) == E_NOTIMPL);
    CHECK(((store_enum_priv_fn)svt[20])(store, 0, app_id, def_id, &kIID_Bogus, &tmp_out) == E_NOTIMPL);
    CHECK(((store_enum_priv_fn)svt[21])(store, 0, NULL, NULL, &kIID_Bogus, &tmp_out) == E_NOTIMPL);
    CHECK(((store_enum_priv_fn)svt[22])(store, 0, NULL, NULL, &kIID_Bogus, &tmp_out) == E_NOTIMPL);

    // Cleanup.
    com_release(custom_ref_id);
    com_release(ref_id);
    com_release(rollback_def_id);
    com_release(other_def_id);
    com_release(def_id);
    com_release(custom_app_id);
    com_release(empty_app_id);
    com_release(rollback_app_id);
    com_release(app_id);
    com_release(appid_auth);
    com_release(id_auth);
    CHECK(com_release(store2) == 0);
    CHECK(com_release(store) == 0);
    CHECK(VirtualFree(guard, 0, MEM_RELEASE));
    DeleteFileW(custom_manifest_path);
    DeleteFileW(bad_manifest_path);
    DeleteFileW(rollback_manifest_path);
    RemoveDirectoryW(work_dir);
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(wks));

    puts("PASS zero_store372");
    return 0;
}
