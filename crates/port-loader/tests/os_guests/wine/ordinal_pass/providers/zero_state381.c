// Dynamic Win64 guest test for mscorwks.dll!GetUserStateManagerInternal (IStateManager).
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *get_user_state_mgr_fn)(DWORD, HANDLE, const GUID *, void **);
typedef HRESULT (WINAPI *get_id_auth_fn)(void **);
typedef HRESULT (WINAPI *get_appid_auth_fn)(void **);
typedef HRESULT (WINAPI *create_act_ctx_fn)(const void *, void **);
typedef void *(WINAPI *cotask_alloc_fn)(SIZE_T);
typedef void (WINAPI *cotask_free_fn)(void *);
typedef BOOL (WINAPI *sh_get_special_folder_w_fn)(HWND, LPWSTR, int, BOOL);

typedef LSTATUS (WINAPI *reg_open_key_ex_w_fn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *reg_query_value_ex_w_fn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *reg_delete_value_w_fn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *reg_close_key_fn)(HKEY);

typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG (WINAPI *addref_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *text_to_id_fn)(void *, DWORD, LPCWSTR, void **);
typedef HRESULT (WINAPI *act_get_appid_fn)(void *, void **);

typedef HRESULT (WINAPI *sm_prepare_fn)(void *, const void *, void *);
typedef HRESULT (WINAPI *sm_set_running_fn)(void *, DWORD, void *, DWORD, DWORD *);
typedef HRESULT (WINAPI *sm_get_fs_loc_fn)(void *, DWORD, void *, void *, const void *, LPWSTR *);
typedef HRESULT (WINAPI *sm_scavenge_fn)(void *, DWORD, DWORD *);

static const GUID kIID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IStateManager =
    {0x07662534, 0x750b, 0x4ed5, {0x9c, 0xfb, 0x1c, 0x5b, 0xc5, 0xac, 0xfd, 0x07}};
static const GUID kIID_IActContext =
    {0x0af57545, 0xa72a, 0x4fbe, {0x81, 0x3c, 0x85, 0x54, 0xed, 0x7d, 0x45, 0x28}};
static const GUID kIID_IDefinitionAppId =
    {0xd91e12d8, 0x98ed, 0x47fa, {0x99, 0x36, 0x39, 0x42, 0x12, 0x83, 0xd5, 0x9b}};
static const GUID kIID_IDefinitionIdentity =
    {0x587bf538, 0x4d90, 0x4a3c, {0x9e, 0xf1, 0x58, 0xa2, 0x00, 0xa8, 0xa9, 0xe7}};
static const GUID kIID_IEnumDefinitionIdentity =
    {0xf3549d9c, 0xfc73, 0x4793, {0x9c, 0x00, 0x1c, 0xd2, 0x04, 0x25, 0x4c, 0x0c}};
static const GUID kIID_Bogus =
    {0x11223344, 0x5566, 0x7788, {0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00}};

// Verified Win64 ABI layouts (mscorwks.dll 0x3786a0, clr53.rs).
typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    void *pContext;
} PrepareAppStateInputs;

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    void *pAppId;
} ActCtxSourceDefAppId;

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    DWORD dwSourceType;
    DWORD _pad;
    const ActCtxSourceDefAppId *pData;
} ActCtxSource;

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    LPCWSTR pszCustomStoreList;
    LPCWSTR pszCultureFallbackList;
    LPCWSTR pszProcessorArchList;
    const ActCtxSource *pSource;
    WORD wProcessorArchitecture;
    WORD _pad;
    DWORD dwComponentStoreType;
} ActCtxParams;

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

static LPWSTR dup_cotask_w(LPCWSTR s) {
    SIZE_T bytes = (wcslen(s) + 1) * sizeof(WCHAR);
    LPWSTR p = (LPWSTR)g_cotask_alloc(bytes);
    if (p) memcpy(p, s, bytes);
    return p;
}

// ---------------------------------------------------------------------------
// Guest-implemented COM callbacks (IDefinitionIdentity, IEnumDefinitionIdentity,
// IDefinitionAppId, IActContext) to verify COM reentry & retired output safety.
// ---------------------------------------------------------------------------

static void *g_retire_on_get_attr = NULL;
static void *g_retire_on_get_appid = NULL;

typedef struct {
    void **vtbl;
    ULONG refs;
    int get_attr_calls;
    LPCWSTR name;
    LPCWSTR version;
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

static HRESULT WINAPI guest_defid_get_attr(void *self, LPCWSTR ns, LPCWSTR name, LPWSTR *out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (ns && ns[0] != 0) return S_OK;
    if (!name) return E_INVALIDARG;
    GuestDefId *obj = (GuestDefId *)self;
    obj->get_attr_calls++;
    if (g_retire_on_get_attr) {
        if (!HeapFree(GetProcessHeap(), 0, g_retire_on_get_attr)) return E_FAIL;
        g_retire_on_get_attr = NULL;
    }
    if (_wcsicmp(name, L"Name") == 0) {
        *out = dup_cotask_w(obj->name);
    } else if (_wcsicmp(name, L"Version") == 0) {
        *out = dup_cotask_w(obj->version);
    } else if (_wcsicmp(name, L"Culture") == 0) {
        *out = dup_cotask_w(L"neutral");
    } else if (_wcsicmp(name, L"PublicKeyToken") == 0) {
        *out = dup_cotask_w(L"0123456789abcdef");
    } else if (_wcsicmp(name, L"ProcessorArchitecture") == 0) {
        *out = dup_cotask_w(L"amd64");
    }
    return S_OK;
}

static HRESULT WINAPI guest_notimpl(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static void *g_guest_defid_vtbl[7] = {
    (void *)guest_defid_qi,
    (void *)guest_defid_addref,
    (void *)guest_defid_release,
    (void *)guest_defid_get_attr,
    (void *)guest_notimpl,
    (void *)guest_notimpl,
    (void *)guest_notimpl,
};

typedef struct {
    void **vtbl;
    ULONG refs;
    GuestDefId *items[2];
    SIZE_T count;
    SIZE_T pos;
} GuestEnumDefId;

static HRESULT WINAPI guest_enum_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IEnumDefinitionIdentity, sizeof(GUID)) == 0) {
        ((GuestEnumDefId *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI guest_enum_addref(void *self) {
    return ++((GuestEnumDefId *)self)->refs;
}

static ULONG WINAPI guest_enum_release(void *self) {
    GuestEnumDefId *obj = (GuestEnumDefId *)self;
    if (obj->refs > 0) obj->refs--;
    return obj->refs;
}

static HRESULT WINAPI guest_enum_next(void *self, SIZE_T celt, void **rg_out, SIZE_T *fetched) {
    GuestEnumDefId *obj = (GuestEnumDefId *)self;
    if (!fetched) return E_POINTER;
    *fetched = 0;
    SIZE_T written = 0;
    while (written < celt && obj->pos < obj->count) {
        GuestDefId *it = obj->items[obj->pos++];
        it->refs++;
        rg_out[written++] = it;
    }
    *fetched = written;
    return (written == celt) ? S_OK : S_FALSE;
}

static void *g_guest_enum_vtbl[7] = {
    (void *)guest_enum_qi,
    (void *)guest_enum_addref,
    (void *)guest_enum_release,
    (void *)guest_enum_next,
    (void *)guest_notimpl,
    (void *)guest_notimpl,
    (void *)guest_notimpl,
};

typedef struct {
    void **vtbl;
    ULONG refs;
    LPCWSTR codebase;
    GuestEnumDefId *enumerator;
} GuestDefAppId;

static HRESULT WINAPI guest_appid_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IDefinitionAppId, sizeof(GUID)) == 0) {
        ((GuestDefAppId *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI guest_appid_addref(void *self) {
    return ++((GuestDefAppId *)self)->refs;
}

static ULONG WINAPI guest_appid_release(void *self) {
    GuestDefAppId *obj = (GuestDefAppId *)self;
    if (obj->refs > 0) obj->refs--;
    return obj->refs;
}

static HRESULT WINAPI guest_appid_get_sub(void *self, LPWSTR *out) {
    (void)self;
    if (!out) return E_POINTER;
    *out = NULL;
    return S_OK;
}

static HRESULT WINAPI guest_appid_get_codebase(void *self, LPWSTR *out) {
    if (!out) return E_POINTER;
    GuestDefAppId *obj = (GuestDefAppId *)self;
    *out = obj->codebase ? dup_cotask_w(obj->codebase) : NULL;
    return S_OK;
}

static HRESULT WINAPI guest_appid_enum_path(void *self, void **pp_enum) {
    if (!pp_enum) return E_POINTER;
    GuestDefAppId *obj = (GuestDefAppId *)self;
    obj->enumerator->pos = 0;
    obj->enumerator->refs++;
    *pp_enum = obj->enumerator;
    return S_OK;
}

static void *g_guest_appid_vtbl[9] = {
    (void *)guest_appid_qi,
    (void *)guest_appid_addref,
    (void *)guest_appid_release,
    (void *)guest_appid_get_sub,
    (void *)guest_notimpl,
    (void *)guest_appid_get_codebase,
    (void *)guest_notimpl,
    (void *)guest_appid_enum_path,
    (void *)guest_notimpl,
};

typedef struct {
    void **vtbl;
    ULONG refs;
    int get_appid_calls;
    GuestDefAppId *app_id;
} GuestActCtx;

static HRESULT WINAPI guest_act_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IActContext, sizeof(GUID)) == 0) {
        ((GuestActCtx *)self)->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI guest_act_addref(void *self) {
    return ++((GuestActCtx *)self)->refs;
}

static ULONG WINAPI guest_act_release(void *self) {
    GuestActCtx *obj = (GuestActCtx *)self;
    if (obj->refs > 0) obj->refs--;
    return obj->refs;
}

static HRESULT WINAPI guest_act_get_appid(void *self, void **pp_appid) {
    if (!pp_appid) return E_POINTER;
    *pp_appid = NULL;
    GuestActCtx *obj = (GuestActCtx *)self;
    obj->get_appid_calls++;
    if (g_retire_on_get_appid) {
        if (!HeapFree(GetProcessHeap(), 0, g_retire_on_get_appid)) return E_FAIL;
        g_retire_on_get_appid = NULL;
    }
    obj->app_id->refs++;
    *pp_appid = obj->app_id;
    return S_OK;
}

static void *g_guest_act_vtbl[4] = {
    (void *)guest_act_qi,
    (void *)guest_act_addref,
    (void *)guest_act_release,
    (void *)guest_act_get_appid,
};

static void *create_act_ctx_for_appid(create_act_ctx_fn p_create_act_ctx, void *app_id) {
    ActCtxSourceDefAppId src_data = { sizeof(ActCtxSourceDefAppId), 0, app_id };
    ActCtxSource src = { sizeof(ActCtxSource), 0, 1, 0, &src_data };
    ActCtxParams params = { sizeof(ActCtxParams), 0x10, NULL, NULL, NULL, &src, 0, 0, 0 };
    void *ctx = NULL;
    if (p_create_act_ctx(&params, &ctx) != S_OK) return NULL;
    return ctx;
}

int main(void) {
    CHECK(sizeof(PrepareAppStateInputs) == 16);
    CHECK(sizeof(ActCtxSourceDefAppId) == 16);
    CHECK(sizeof(ActCtxSource) == 24);
    CHECK(sizeof(ActCtxParams) == 48);

    HMODULE wks = LoadLibraryW(L"mscorwks.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    CHECK(wks && is_port_builtin(wks) && ole && adv && sh32);

    get_user_state_mgr_fn p_get_sm =
        (get_user_state_mgr_fn)(void *)GetProcAddress(wks, "GetUserStateManagerInternal");
    get_id_auth_fn p_get_id_auth =
        (get_id_auth_fn)(void *)GetProcAddress(wks, "GetIdentityAuthority");
    get_appid_auth_fn p_get_appid_auth =
        (get_appid_auth_fn)(void *)GetProcAddress(wks, "GetAppIdAuthority");
    create_act_ctx_fn p_create_act_ctx =
        (create_act_ctx_fn)(void *)GetProcAddress(wks, "CreateActContextInternal");
    g_cotask_alloc = (cotask_alloc_fn)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    cotask_free_fn p_cotask_free = (cotask_free_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");
    reg_open_key_ex_w_fn p_reg_open = (reg_open_key_ex_w_fn)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    reg_query_value_ex_w_fn p_reg_query =
        (reg_query_value_ex_w_fn)(void *)GetProcAddress(adv, "RegQueryValueExW");
    reg_delete_value_w_fn p_reg_delete_val =
        (reg_delete_value_w_fn)(void *)GetProcAddress(adv, "RegDeleteValueW");
    reg_close_key_fn p_reg_close = (reg_close_key_fn)(void *)GetProcAddress(adv, "RegCloseKey");
    sh_get_special_folder_w_fn p_sh_special =
        (sh_get_special_folder_w_fn)(void *)GetProcAddress(sh32, "SHGetSpecialFolderPathW");
    CHECK(p_get_sm && p_get_id_auth && p_get_appid_auth && p_create_act_ctx);
    CHECK(g_cotask_alloc && p_cotask_free && p_reg_open && p_reg_query && p_reg_delete_val && p_reg_close && p_sh_special);

    // 1. Entrypoint parameter validation, guard pages, and aliasing.
    void *out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_sm(1, NULL, &kIID_IStateManager, &out) == E_INVALIDARG);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_sm(0, (HANDLE)(uintptr_t)0x4, &kIID_IStateManager, &out) == E_NOTIMPL);
    CHECK(out == NULL);

    CHECK(p_get_sm(0, NULL, &kIID_IStateManager, NULL) == E_POINTER);

    out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_sm(0, NULL, NULL, &out) == E_POINTER);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0xdead;
    CHECK(p_get_sm(0, NULL, &kIID_Bogus, &out) == E_NOINTERFACE);
    CHECK(out == NULL);

    BYTE *guard = (BYTE *)VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(guard != NULL);
    CHECK(p_get_sm(0, NULL, (const GUID *)guard, &out) == E_POINTER);
    CHECK(p_get_sm(0, NULL, &kIID_IStateManager, (void **)guard) == E_POINTER);

    union {
        GUID g;
        void *p;
    } alias;
    alias.g = kIID_IStateManager;
    CHECK(p_get_sm(0, NULL, &alias.g, &alias.p) == S_OK && alias.p != NULL);
    CHECK(com_release(alias.p) == 0);

    // Open IStateManager and verify QI / AddRef / Release.
    void *sm = NULL;
    CHECK(p_get_sm(0, NULL, &kIID_IStateManager, &sm) == S_OK && sm != NULL);
    void *unk = NULL;
    CHECK(com_qi(sm, &kIID_IUnknown, &unk) == S_OK && unk == sm);
    CHECK(com_addref(sm) == 3);
    CHECK(com_release(unk) == 2);
    CHECK(com_release(sm) == 1);
    void *bad_qi = (void *)(uintptr_t)1;
    CHECK(com_qi(sm, &kIID_Bogus, &bad_qi) == E_NOINTERFACE && bad_qi == NULL);

    void **vt = *(void ***)sm;

    // 2. Construct ClickOnce IDefinitionAppId + guest IActContext via mscorwks exports.
    void *id_auth = NULL;
    void *appid_auth = NULL;
    CHECK(p_get_id_auth(&id_auth) == S_OK && id_auth != NULL);
    CHECK(p_get_appid_auth(&appid_auth) == S_OK && appid_auth != NULL);

    LPCWSTR app_v2_text =
        L"http://localhost/state381/State381App.application#"
        L"State381App.application, Version=2.1.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64/"
        L"State381App.exe, Version=2.1.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64, Type=win32";
    LPCWSTR app_v1_text =
        L"http://localhost/state381/State381App.application#"
        L"State381App.application, Version=1.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64/"
        L"State381App.exe, Version=1.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64, Type=win32";
    LPCWSTR app_v3_text =
        L"http://localhost/state381/State381App.application#"
        L"State381App.application, Version=3.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64/"
        L"State381App.exe, Version=3.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64, Type=win32";
    LPCWSTR expected_key_v2 = L"stat..tion_0123456789abcdef_0002.0001_1b9b4e8f0d37ceb7";

    void *app_v2 = NULL, *app_v1 = NULL, *app_v3 = NULL, *comp_id = NULL;
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, app_v2_text, &app_v2) == S_OK && app_v2);
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, app_v1_text, &app_v1) == S_OK && app_v1);
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, app_v3_text, &app_v3) == S_OK && app_v3);
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[3])(id_auth, 0,
          L"State381App.exe, Version=2.1.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64",
          &comp_id) == S_OK && comp_id);

    void *ctx_v2 = create_act_ctx_for_appid(p_create_act_ctx, app_v2);
    void *ctx_v1 = create_act_ctx_for_appid(p_create_act_ctx, app_v1);
    void *ctx_v3 = create_act_ctx_for_appid(p_create_act_ctx, app_v3);
    CHECK(ctx_v2 && ctx_v1 && ctx_v3);

    // 3. SetApplicationRunningState parameter validation & guard pages.
    DWORD disp = 99;
    CHECK(((sm_set_running_fn)vt[4])(sm, 1, ctx_v2, 1, &disp) == E_INVALIDARG && disp == 0);
    disp = 99;
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, NULL, 1, &disp) == E_POINTER && disp == 0);
    disp = 99;
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, ctx_v2, 0, &disp) == E_INVALIDARG && disp == 0);
    disp = 99;
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, ctx_v2, 3, &disp) == E_INVALIDARG && disp == 0);
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, ctx_v2, 1, (DWORD *)guard) == E_POINTER);
    void *bad_vtbl_obj = guard;
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, &bad_vtbl_obj, 1, &disp) == E_POINTER);

    // 4. Verified positive SetApplicationRunningState lifecycle & retail registry state.
    disp = 99;
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, ctx_v2, 1, &disp) == S_OK && disp == 0x00000001);

    disp = 99;
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, ctx_v2, 2, &disp) == S_OK && disp == 0x00020002);

    // Inspect persisted HasRunBefore value under exact retail registry key.
    WCHAR app_reg_key[512] = {0};
    swprintf(app_reg_key, 512,
             L"Software\\Classes\\Software\\Microsoft\\Windows\\CurrentVersion\\Deployment\\SideBySide\\2.0\\StateManager\\Applications\\%ls",
             expected_key_v2);
    HKEY h_app_key = NULL;
    CHECK(p_reg_open(HKEY_CURRENT_USER, app_reg_key, 0, KEY_READ | KEY_SET_VALUE, &h_app_key) == ERROR_SUCCESS);
    DWORD reg_ty = 0;
    BYTE has_run = 0;
    DWORD has_run_sz = sizeof(has_run);
    CHECK(p_reg_query(h_app_key, L"HasRunBefore", NULL, &reg_ty, &has_run, &has_run_sz) == ERROR_SUCCESS);
    CHECK(reg_ty == REG_BINARY && has_run_sz == 1 && has_run == 1);

    // Open a second IStateManager handle and verify persistent state across handles.
    void *sm2 = NULL;
    CHECK(p_get_sm(0, NULL, &kIID_IStateManager, &sm2) == S_OK && sm2 != NULL);
    void **vt2 = *(void ***)sm2;

    disp = 99;
    CHECK(((sm_set_running_fn)vt2[4])(sm2, 0, ctx_v2, 2, &disp) == S_OK && disp == 0x00000002);
    // Optional pulDisposition == NULL succeeds.
    CHECK(((sm_set_running_fn)vt2[4])(sm2, 0, ctx_v2, 2, NULL) == S_OK);
    // Same AppId STARTING -> DISP_STARTING (1).
    disp = 99;
    CHECK(((sm_set_running_fn)vt2[4])(sm2, 0, ctx_v2, 1, &disp) == S_OK && disp == 0x00000001);
    // Older version STARTING (downgrade) skips migration -> DISP_STARTING (1).
    disp = 99;
    CHECK(((sm_set_running_fn)vt2[4])(sm2, 0, ctx_v1, 1, &disp) == S_OK && disp == 0x00000001);
    // Newer version STARTING would require CDF PerformMigration -> honest E_NOTIMPL.
    disp = 99;
    CHECK(((sm_set_running_fn)vt2[4])(sm2, 0, ctx_v3, 1, &disp) == E_NOTIMPL && disp == 0);

    // Deleting HasRunBefore genuinely resets first-run state -> 0x00020002 again.
    CHECK(p_reg_delete_val(h_app_key, L"HasRunBefore") == ERROR_SUCCESS);
    p_reg_close(h_app_key);
    disp = 99;
    CHECK(((sm_set_running_fn)vt2[4])(sm2, 0, ctx_v2, 2, &disp) == S_OK && disp == 0x00020002);

    // 5. Verified positive GetApplicationStateFilesystemLocation via IActContext::GetAppId.
    void *ctx_appid = NULL;
    CHECK(((act_get_appid_fn)(*(void ***)ctx_v2)[3])(ctx_v2, &ctx_appid) == S_OK && ctx_appid != NULL);

    LPWSTR fs_path = (LPWSTR)(uintptr_t)1;
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 1, ctx_appid, NULL, NULL, &fs_path) == E_INVALIDARG && fs_path == NULL);
    fs_path = (LPWSTR)(uintptr_t)1;
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, NULL, NULL, NULL, &fs_path) == E_POINTER && fs_path == NULL);
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, ctx_appid, NULL, NULL, NULL) == E_POINTER);
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, ctx_appid, NULL, NULL, (LPWSTR *)guard) == E_POINTER);
    // Non-null pCoordinateList or valid pComponent return E_NOTIMPL per retail 0x378a94 / 0x361eee.
    DWORD dummy_coord[2] = { 0, 0 };
    fs_path = (LPWSTR)(uintptr_t)1;
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, ctx_appid, NULL, dummy_coord, &fs_path) == E_NOTIMPL && fs_path == NULL);
    fs_path = (LPWSTR)(uintptr_t)1;
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, ctx_appid, comp_id, NULL, &fs_path) == E_NOTIMPL && fs_path == NULL);
    fs_path = (LPWSTR)(uintptr_t)1;
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, &bad_vtbl_obj, NULL, NULL, &fs_path) == E_POINTER && fs_path == NULL);

    fs_path = NULL;
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, ctx_appid, NULL, NULL, &fs_path) == S_OK && fs_path != NULL);

    // Corroborate exact LocalAppData + StateStore_RandomString 8.3 split + exact key form.
    WCHAR local_appdata[MAX_PATH] = {0};
    CHECK(p_sh_special(NULL, local_appdata, 0x001C, FALSE));
    HKEY h_sm_root = NULL;
    CHECK(p_reg_open(HKEY_CURRENT_USER,
          L"Software\\Classes\\Software\\Microsoft\\Windows\\CurrentVersion\\Deployment\\SideBySide\\2.0\\StateManager",
          0, KEY_READ, &h_sm_root) == ERROR_SUCCESS);
    WCHAR rand_str[64] = {0};
    DWORD rand_ty = 0;
    DWORD rand_sz = sizeof(rand_str);
    CHECK(p_reg_query(h_sm_root, L"StateStore_RandomString", NULL, &rand_ty, (LPBYTE)rand_str, &rand_sz) == ERROR_SUCCESS);
    p_reg_close(h_sm_root);
    CHECK(rand_ty == REG_SZ && wcslen(rand_str) >= 22);

    WCHAR expected_path[1024] = {0};
    swprintf(expected_path, 1024,
             L"%ls\\Apps\\2.0\\Data\\%.8ls.%.3ls\\%.8ls.%.3ls\\%ls\\Data",
             local_appdata,
             rand_str, rand_str + 8,
             rand_str + 11, rand_str + 19,
             expected_key_v2);
    CHECK(wcscmp(fs_path, expected_path) == 0);

    // Second IStateManager instance returns the exact same location.
    LPWSTR fs_path2 = NULL;
    CHECK(((sm_get_fs_loc_fn)vt2[5])(sm2, 0, ctx_appid, NULL, NULL, &fs_path2) == S_OK && fs_path2 != NULL);
    CHECK(wcscmp(fs_path, fs_path2) == 0);
    p_cotask_free(fs_path2);
    p_cotask_free(fs_path);
    com_release(ctx_appid);

    // 6. Guest COM callbacks: unaligned outputs + callback lifetime retirement checks.
    GuestDefId cb_dep = { g_guest_defid_vtbl, 1, 0, L"CbState381.application", L"1.2.3.4" };
    GuestDefId cb_exe = { g_guest_defid_vtbl, 1, 0, L"CbState381.exe", L"1.2.3.4" };
    GuestEnumDefId cb_enum = { g_guest_enum_vtbl, 1, { &cb_dep, &cb_exe }, 2, 0 };
    GuestDefAppId cb_appid = { g_guest_appid_vtbl, 1, L"http://localhost/cb381/CbState381.application", &cb_enum };
    GuestActCtx cb_act = { g_guest_act_vtbl, 1, 0, &cb_appid };

    // Retire unaligned pulDisposition inside GuestActCtx::GetAppId -> E_POINTER and NO registry write.
    g_retire_on_get_appid = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(g_retire_on_get_appid != NULL);
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, &cb_act, 2, (DWORD *)((BYTE *)g_retire_on_get_appid + 3)) == E_POINTER);
    CHECK(g_retire_on_get_appid == NULL);
    CHECK(cb_act.refs == 1 && cb_appid.refs == 1 && cb_enum.refs == 1 && cb_dep.refs == 1 && cb_exe.refs == 1);

    // Now run cb_act with a live unaligned pulDisposition -> must still be RUNNING_FIRST_TIME (0x20002),
    // proving the retired-output call did NOT commit HasRunBefore.
    BYTE *live_disp_buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(live_disp_buf != NULL);
    CHECK(((sm_set_running_fn)vt[4])(sm, 0, &cb_act, 2, (DWORD *)(live_disp_buf + 3)) == S_OK);
    DWORD unaligned_disp = 0;
    memcpy(&unaligned_disp, live_disp_buf + 3, sizeof(DWORD));
    CHECK(unaligned_disp == 0x00020002);
    CHECK(cb_act.get_appid_calls >= 2 && cb_dep.get_attr_calls >= 5);
    CHECK(cb_act.refs == 1 && cb_appid.refs == 1 && cb_enum.refs == 1 && cb_dep.refs == 1 && cb_exe.refs == 1);
    HeapFree(GetProcessHeap(), 0, live_disp_buf);

    // Retire unaligned ppszPath inside GuestDefId::GetAttribute -> E_POINTER, balanced refs.
    g_retire_on_get_attr = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(g_retire_on_get_attr != NULL);
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, &cb_appid, NULL, NULL,
          (LPWSTR *)((BYTE *)g_retire_on_get_attr + 3)) == E_POINTER);
    CHECK(g_retire_on_get_attr == NULL);
    CHECK(cb_appid.refs == 1 && cb_enum.refs == 1 && cb_dep.refs == 1 && cb_exe.refs == 1);

    // Live unaligned ppszPath through guest COM callback succeeds.
    BYTE *live_path_buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(live_path_buf != NULL);
    CHECK(((sm_get_fs_loc_fn)vt[5])(sm, 0, &cb_appid, NULL, NULL, (LPWSTR *)(live_path_buf + 3)) == S_OK);
    LPWSTR cb_path = NULL;
    memcpy(&cb_path, live_path_buf + 3, sizeof(LPWSTR));
    CHECK(cb_path != NULL && wcsstr(cb_path, L"\\Apps\\2.0\\Data\\") != NULL &&
          wcsstr(cb_path, L"cbst..tion_0123456789abcdef_0001.0002_") != NULL);
    p_cotask_free(cb_path);
    HeapFree(GetProcessHeap(), 0, live_path_buf);
    CHECK(cb_appid.refs == 1 && cb_enum.refs == 1 && cb_dep.refs == 1 && cb_exe.refs == 1);

    // 7. Unimplemented IStateManager slots (slot 3 PrepareApplicationState, slot 6 Scavenge).
    PrepareAppStateInputs prep_bad_sz = { 4, 1, ctx_v2 };
    PrepareAppStateInputs prep_bad_fl = { sizeof(PrepareAppStateInputs), 0, ctx_v2 };
    PrepareAppStateInputs prep_null_ctx = { sizeof(PrepareAppStateInputs), 1, NULL };
    PrepareAppStateInputs prep_ok = { sizeof(PrepareAppStateInputs), 1, ctx_v2 };
    DWORD prep_out[4] = { 0 };
    CHECK(((sm_prepare_fn)vt[3])(sm, NULL, prep_out) == E_POINTER);
    CHECK(((sm_prepare_fn)vt[3])(sm, guard, prep_out) == E_POINTER);
    CHECK(((sm_prepare_fn)vt[3])(sm, &prep_bad_sz, prep_out) == E_INVALIDARG);
    CHECK(((sm_prepare_fn)vt[3])(sm, &prep_bad_fl, prep_out) == E_INVALIDARG);
    CHECK(((sm_prepare_fn)vt[3])(sm, &prep_null_ctx, prep_out) == E_POINTER);
    CHECK(((sm_prepare_fn)vt[3])(sm, &prep_ok, guard) == E_POINTER);
    CHECK(((sm_prepare_fn)vt[3])(sm, &prep_ok, prep_out) == E_NOTIMPL);

    disp = 99;
    CHECK(((sm_scavenge_fn)vt[6])(sm, 1, &disp) == E_INVALIDARG && disp == 0);
    CHECK(((sm_scavenge_fn)vt[6])(sm, 0, (DWORD *)guard) == E_POINTER);
    disp = 99;
    CHECK(((sm_scavenge_fn)vt[6])(sm, 0, &disp) == E_NOTIMPL && disp == 0);
    CHECK(((sm_scavenge_fn)vt[6])(sm, 0, NULL) == E_NOTIMPL);

    // Cleanup.
    com_release(ctx_v3);
    com_release(ctx_v1);
    com_release(ctx_v2);
    com_release(comp_id);
    com_release(app_v3);
    com_release(app_v1);
    com_release(app_v2);
    com_release(appid_auth);
    com_release(id_auth);
    CHECK(com_release(sm2) == 0);
    CHECK(com_release(sm) == 0);
    CHECK(VirtualFree(guard, 0, MEM_RELEASE));
    CHECK(FreeLibrary(sh32));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(wks));

    puts("PASS zero_state381");
    return 0;
}
