// Dynamic Win64 guest regression for shell32.dll ordinal #91 (SHFindComputer):
//   BOOL WINAPI SHFindComputer(PCIDLIST_ABSOLUTE pidlRoot,
//                              PCIDLIST_ABSOLUTE pidlSavedSearch);
// Verified against retail x64 shell32.dll (Win10 RVA 0x20ecf0, Win11 RVA
// 0x215160 -> delay-load forward to windows.storage.dll RVA 0x567e30):
//   - Ignores both PCIDLIST_ABSOLUTE parameters without dereferencing them.
//   - Calls CoCreateInstance(
//         &CLSID_ShellSearchExt {169a0691-8df9-11d1-a1c4-00c04fd75d13},
//         NULL,
//         CLSCTX_INPROC_SERVER (1),
//         &IID_IContextMenu {000214e4-0000-0000-c000-000000000046},
//         &pcm).
//   - If CoCreateInstance fails (hr < 0), returns FALSE (0) without calling
//     InvokeCommand or Release.
//   - On success, builds a 56-byte CMINVOKECOMMANDINFOA on the stack with
//     cbSize = 56 (0x38), lpParameters = "{996E1EB1-B524-11d1-9120-00A0C98BA67D}",
//     nShow = 1 (SW_SHOWNORMAL), and all remaining fields zeroed.
//   - Invokes IContextMenu::InvokeCommand (vtable slot 4, +0x20), then
//     unconditionally calls IContextMenu::Release (vtable slot 2, +0x10).
//   - Returns TRUE (1) iff SUCCEEDED(hr_invoke), else FALSE (0).
//
// Uses only an in-process guest IClassFactory / IContextMenu registered via
// CoRegisterClassObject (zero shell UI or network actions).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define F407_CLSCTX_INPROC_SERVER   1u
#define F407_CLSCTX_LOCAL_SERVER    4u
#define F407_REGCLS_SINGLEUSE       0u
#define F407_REGCLS_MULTIPLEUSE     1u
#define F407_SW_SHOWNORMAL          1

#define F407_S_OK                   ((HRESULT)0x00000000L)
#define F407_S_FALSE                ((HRESULT)0x00000001L)
#define F407_HR_POS_CUSTOM          ((HRESULT)0x00040123L)
#define F407_E_NOTIMPL              ((HRESULT)0x80004001L)
#define F407_E_NOINTERFACE          ((HRESULT)0x80004002L)
#define F407_E_POINTER              ((HRESULT)0x80004003L)
#define F407_E_FAIL                 ((HRESULT)0x80004005L)
#define F407_CLASS_E_NOAGGREGATION  ((HRESULT)0x80040110L)
#define F407_CLASS_E_CLASSNOTAVAIL  ((HRESULT)0x80040111L)
#define F407_E_ACCESSDENIED         ((HRESULT)0x80070005L)
#define F407_E_OUTOFMEMORY          ((HRESULT)0x8007000EL)

#define F407_MAX_MENUS              4u
#define F407_MAX_EVENTS             16u
#define F407_PARAM_BUF_CAP          64u
#define F407_GUARD_PAGE_SIZE        0x4000u

static const char kExpectedParams[] = "{996E1EB1-B524-11d1-9120-00A0C98BA67D}";

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIID_IContextMenu = {
    0x000214e4u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kCLSID_ShellSearchExt = {
    0x169a0691u, 0x8df9u, 0x11d1u,
    { 0xa1u, 0xc4u, 0x00u, 0xc0u, 0x4fu, 0xd7u, 0x5du, 0x13u }
};

typedef struct {
    DWORD  cbSize;        // +0x00
    DWORD  fMask;         // +0x04
    HWND   hwnd;          // +0x08
    LPCSTR lpVerb;        // +0x10
    LPCSTR lpParameters;  // +0x18
    LPCSTR lpDirectory;   // +0x20
    int    nShow;         // +0x28
    DWORD  dwHotKey;      // +0x2c
    HANDLE hIcon;         // +0x30
} TestCmInvokeCommandInfoA;

_Static_assert(sizeof(GUID) == 16u, "GUID size");
_Static_assert(sizeof(TestCmInvokeCommandInfoA) == 56u, "CMINVOKECOMMANDINFOA size");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, cbSize) == 0x00u, "cbSize offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, fMask) == 0x04u, "fMask offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, hwnd) == 0x08u, "hwnd offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, lpVerb) == 0x10u, "lpVerb offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, lpParameters) == 0x18u, "lpParameters offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, lpDirectory) == 0x20u, "lpDirectory offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, nShow) == 0x28u, "nShow offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, dwHotKey) == 0x2cu, "dwHotKey offset");
_Static_assert(offsetof(TestCmInvokeCommandInfoA, hIcon) == 0x30u, "hIcon offset");

typedef BOOL    (WINAPI *fn_sh_find_computer)(const void *, const void *);
typedef HRESULT (WINAPI *fn_co_init_ex)(LPVOID, DWORD);
typedef void    (WINAPI *fn_co_uninit)(void);
typedef HRESULT (WINAPI *fn_co_reg_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_co_revoke_class)(DWORD);

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static void store_ptr_unaligned(void **dst, void *val) {
    memcpy(dst, &val, sizeof(val));
}

// ---------------------------------------------------------------------------
// Bounded lifecycle trace and guest COM IClassFactory / IContextMenu mocks
// ---------------------------------------------------------------------------

enum {
    EV_NONE = 0,
    EV_CREATE = 1,
    EV_INVOKE = 2,
    EV_RELEASE = 3,
    EV_UNEXPECTED = 4
};

typedef struct {
    unsigned kind;
    unsigned slot;
} TraceEvent;

typedef struct FindMenu FindMenu;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(FindMenu *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(FindMenu *);
    ULONG   (WINAPI *Release)(FindMenu *);
    HRESULT (WINAPI *QueryContextMenu)(FindMenu *, HMENU, UINT, UINT, UINT, UINT);
    HRESULT (WINAPI *InvokeCommand)(FindMenu *, const void *);
    HRESULT (WINAPI *GetCommandString)(FindMenu *, uintptr_t, UINT, UINT *, char *, UINT);
} FindMenuVtbl;

_Static_assert(offsetof(FindMenuVtbl, Release) == 0x10u, "IUnknown::Release slot 2");
_Static_assert(offsetof(FindMenuVtbl, InvokeCommand) == 0x20u, "IContextMenu::InvokeCommand slot 4");

struct FindMenu {
    const FindMenuVtbl *lpVtbl;
    unsigned id;
    LONG refs;
    unsigned qi_calls;
    unsigned addref_calls;
    unsigned release_calls;
    unsigned query_ctx_calls;
    unsigned invoke_calls;
    unsigned get_cmd_str_calls;
    int saw_non_null_pici;
    int ici_valid;
    int post_reenter_ici_intact;
    BOOL reenter_inner_ok;
    TestCmInvokeCommandInfoA captured_ici;
    char saved_params[F407_PARAM_BUF_CAP];
};

typedef struct FindFactory FindFactory;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(FindFactory *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(FindFactory *);
    ULONG   (WINAPI *Release)(FindFactory *);
    HRESULT (WINAPI *CreateInstance)(FindFactory *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(FindFactory *, BOOL);
} FindFactoryVtbl;

_Static_assert(offsetof(FindFactoryVtbl, CreateInstance) == 0x18u, "IClassFactory::CreateInstance slot 3");

struct FindFactory {
    const FindFactoryVtbl *lpVtbl;
    LONG refs;
    unsigned qi_calls;
    unsigned addref_calls;
    unsigned release_calls;
    unsigned create_calls;
    unsigned lock_calls;
    int saw_iid;
    void *last_outer;
    GUID last_iid;
};

typedef struct {
    HRESULT create_hr;
    HRESULT invoke_hr;
    HRESULT reenter_inner_invoke_hr;
    int refuse_factory_qi;
    int reenter;
    fn_sh_find_computer sh_find_computer;
} TestConfig;

static TestConfig g_cfg;
static FindMenu g_menus[F407_MAX_MENUS];
static unsigned g_next_menu = 0u;
static TraceEvent g_events[F407_MAX_EVENTS];
static unsigned g_event_count = 0u;
static int g_event_overflow = 0;

static void record_event(unsigned kind, unsigned slot) {
    if (g_event_count < F407_MAX_EVENTS) {
        g_events[g_event_count].kind = kind;
        g_events[g_event_count].slot = slot;
        ++g_event_count;
    } else {
        g_event_overflow = 1;
    }
}

static int validate_ici(const TestCmInvokeCommandInfoA *ici, char *out_params, size_t out_cap) {
    if (out_cap > 0u) {
        out_params[0] = '\0';
    }
    if (ici->cbSize != 56u ||
        ici->fMask != 0u ||
        ici->hwnd != NULL ||
        ici->lpVerb != NULL ||
        ici->lpParameters == NULL ||
        ici->lpDirectory != NULL ||
        ici->nShow != F407_SW_SHOWNORMAL ||
        ici->dwHotKey != 0u ||
        ici->hIcon != NULL) {
        return 0;
    }
    size_t i = 0u;
    for (; i + 1u < out_cap; ++i) {
        char ch = ici->lpParameters[i];
        out_params[i] = ch;
        if (ch == '\0') {
            break;
        }
    }
    if (i + 1u == out_cap) {
        out_params[out_cap - 1u] = '\0';
        return 0;
    }
    return strcmp(out_params, kExpectedParams) == 0;
}

static HRESULT WINAPI menu_qi(FindMenu *self, const GUID *riid, void **ppv) {
    ++self->qi_calls;
    if (!ppv || !riid) {
        return F407_E_POINTER;
    }
    store_ptr_unaligned(ppv, NULL);
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_IContextMenu)) {
        InterlockedIncrement(&self->refs);
        store_ptr_unaligned(ppv, self);
        return F407_S_OK;
    }
    return F407_E_NOINTERFACE;
}

static ULONG WINAPI menu_addref(FindMenu *self) {
    ++self->addref_calls;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI menu_release(FindMenu *self) {
    ++self->release_calls;
    record_event(EV_RELEASE, self->id);
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI menu_query_ctx_menu(
    FindMenu *self, HMENU hmenu, UINT idx, UINT first, UINT last, UINT flags
) {
    (void)hmenu; (void)idx; (void)first; (void)last; (void)flags;
    ++self->query_ctx_calls;
    record_event(EV_UNEXPECTED, self->id);
    return F407_E_NOTIMPL;
}

static HRESULT WINAPI menu_invoke_command(FindMenu *self, const void *pici_raw) {
    ++self->invoke_calls;
    record_event(EV_INVOKE, self->id);

    if (pici_raw == NULL) {
        self->saw_non_null_pici = 0;
        self->ici_valid = 0;
        return F407_E_POINTER;
    }

    self->saw_non_null_pici = 1;
    memcpy(&self->captured_ici, pici_raw, sizeof(self->captured_ici));
    self->ici_valid = validate_ici(&self->captured_ici, self->saved_params, sizeof(self->saved_params));

    if (g_cfg.reenter && self->id == 0u && g_cfg.sh_find_computer != NULL) {
        g_cfg.reenter = 0;
        HRESULT saved_invoke_hr = g_cfg.invoke_hr;
        g_cfg.invoke_hr = g_cfg.reenter_inner_invoke_hr;
        self->reenter_inner_ok = g_cfg.sh_find_computer(NULL, NULL);
        g_cfg.invoke_hr = saved_invoke_hr;

        // Re-read outer pici_raw to prove inner call did not overwrite outer stack state.
        TestCmInvokeCommandInfoA after_ici;
        char after_params[F407_PARAM_BUF_CAP];
        memcpy(&after_ici, pici_raw, sizeof(after_ici));
        self->post_reenter_ici_intact =
            (memcmp(&after_ici, &self->captured_ici, sizeof(after_ici)) == 0) &&
            validate_ici(&after_ici, after_params, sizeof(after_params));
    }

    return g_cfg.invoke_hr;
}

static HRESULT WINAPI menu_get_cmd_string(
    FindMenu *self, uintptr_t id_cmd, UINT type, UINT *reserved, char *name, UINT cch_max
) {
    (void)id_cmd; (void)type; (void)reserved; (void)name; (void)cch_max;
    ++self->get_cmd_str_calls;
    record_event(EV_UNEXPECTED, self->id);
    return F407_E_NOTIMPL;
}

static const FindMenuVtbl kMenuVtbl = {
    menu_qi,
    menu_addref,
    menu_release,
    menu_query_ctx_menu,
    menu_invoke_command,
    menu_get_cmd_string
};

static HRESULT WINAPI factory_qi(FindFactory *self, const GUID *riid, void **ppv) {
    ++self->qi_calls;
    if (!ppv || !riid) {
        return F407_E_POINTER;
    }
    store_ptr_unaligned(ppv, NULL);
    if (g_cfg.refuse_factory_qi && guid_eq(riid, &kIID_IClassFactory)) {
        return F407_E_NOINTERFACE;
    }
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_IClassFactory)) {
        InterlockedIncrement(&self->refs);
        store_ptr_unaligned(ppv, self);
        return F407_S_OK;
    }
    return F407_E_NOINTERFACE;
}

static ULONG WINAPI factory_addref(FindFactory *self) {
    ++self->addref_calls;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI factory_release(FindFactory *self) {
    ++self->release_calls;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI factory_create(
    FindFactory *self, void *outer, const GUID *riid, void **ppv
) {
    ++self->create_calls;
    self->last_outer = outer;
    if (riid != NULL) {
        memcpy(&self->last_iid, riid, sizeof(GUID));
        self->saw_iid = 1;
    } else {
        memset(&self->last_iid, 0, sizeof(GUID));
        self->saw_iid = 0;
    }
    if (!ppv) {
        return F407_E_POINTER;
    }
    store_ptr_unaligned(ppv, NULL);
    if (outer != NULL) {
        return F407_CLASS_E_NOAGGREGATION;
    }
    if (!riid || !guid_eq(riid, &kIID_IContextMenu)) {
        return F407_E_NOINTERFACE;
    }
    if (FAILED(g_cfg.create_hr)) {
        return g_cfg.create_hr;
    }
    if (g_next_menu >= F407_MAX_MENUS) {
        return F407_E_OUTOFMEMORY;
    }
    unsigned slot = g_next_menu++;
    FindMenu *m = &g_menus[slot];
    memset(m, 0, sizeof(*m));
    m->lpVtbl = &kMenuVtbl;
    m->id = slot;
    m->refs = 1;
    record_event(EV_CREATE, slot);
    store_ptr_unaligned(ppv, m);
    return g_cfg.create_hr;
}

static HRESULT WINAPI factory_lock(FindFactory *self, BOOL lock) {
    (void)lock;
    ++self->lock_calls;
    return F407_S_OK;
}

static const FindFactoryVtbl kFactoryVtbl = {
    factory_qi,
    factory_addref,
    factory_release,
    factory_create,
    factory_lock
};

static FindFactory g_factory;

static void reset_case(HRESULT create_hr, HRESULT invoke_hr) {
    g_cfg.create_hr = create_hr;
    g_cfg.invoke_hr = invoke_hr;
    g_cfg.reenter_inner_invoke_hr = F407_S_OK;
    g_cfg.refuse_factory_qi = 0;
    g_cfg.reenter = 0;
    memset(g_menus, 0, sizeof(g_menus));
    g_next_menu = 0u;
    memset(g_events, 0, sizeof(g_events));
    g_event_count = 0u;
    g_event_overflow = 0;
    g_factory.create_calls = 0u;
    g_factory.lock_calls = 0u;
    g_factory.saw_iid = 0;
    g_factory.last_outer = (void *)(uintptr_t)0x1u;
    memset(&g_factory.last_iid, 0, sizeof(GUID));
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(shell32 != NULL && ole32 != NULL);
    CHECK(is_port_builtin(shell32) && is_port_builtin(ole32));

    // Verify shell32.dll ordinal 91 / SHFindComputer export resolution.
    fn_sh_find_computer p_by_ord =
        (fn_sh_find_computer)(void *)GetProcAddress(shell32, MAKEINTRESOURCEA(91));
    fn_sh_find_computer p_by_name =
        (fn_sh_find_computer)(void *)GetProcAddress(shell32, "SHFindComputer");
    CHECK(p_by_ord != NULL);
    CHECK(p_by_name == p_by_ord);
    CHECK(GetProcAddress(shell32, "#91") == NULL);

    fn_co_init_ex p_co_init_ex =
        (fn_co_init_ex)(void *)GetProcAddress(ole32, "CoInitializeEx");
    fn_co_uninit p_co_uninit =
        (fn_co_uninit)(void *)GetProcAddress(ole32, "CoUninitialize");
    fn_co_reg_class p_co_reg =
        (fn_co_reg_class)(void *)GetProcAddress(ole32, "CoRegisterClassObject");
    fn_co_revoke_class p_co_revoke =
        (fn_co_revoke_class)(void *)GetProcAddress(ole32, "CoRevokeClassObject");
    CHECK(p_co_init_ex && p_co_uninit && p_co_reg && p_co_revoke);

    CHECK(SUCCEEDED(p_co_init_ex(NULL, 0u)));

    g_cfg.sh_find_computer = p_by_ord;
    memset(&g_factory, 0, sizeof(g_factory));
    g_factory.lpVtbl = &kFactoryVtbl;
    g_factory.refs = 1;

    // -----------------------------------------------------------------------
    // 1. Unregistered CLSID: returns FALSE without shell or network actions
    // -----------------------------------------------------------------------
    {
        unsigned char unaligned_pidl[8];
        memset(unaligned_pidl, 0, sizeof(unaligned_pidl));
        CHECK(p_by_ord(NULL, NULL) == FALSE);
        CHECK(p_by_ord(unaligned_pidl + 1, unaligned_pidl + 3) == FALSE);
        CHECK(g_factory.create_calls == 0u);
    }

    // -----------------------------------------------------------------------
    // 2. Wrong CLSCTX (LOCAL_SERVER + SINGLEUSE only): must NOT match INPROC
    // -----------------------------------------------------------------------
    {
        reset_case(F407_S_OK, F407_S_OK);
        DWORD local_cookie = 0u;
        CHECK(p_co_reg(
            &kCLSID_ShellSearchExt,
            &g_factory,
            F407_CLSCTX_LOCAL_SERVER,
            F407_REGCLS_SINGLEUSE,
            &local_cookie) == F407_S_OK);
        CHECK(local_cookie != 0u);
        CHECK(g_factory.refs == 2);

        CHECK(p_by_ord(NULL, NULL) == FALSE);
        CHECK(g_factory.create_calls == 0u);
        CHECK(g_next_menu == 0u);
        CHECK(g_factory.refs == 2);

        CHECK(p_co_revoke(local_cookie) == F407_S_OK);
        CHECK(g_factory.refs == 1);
    }

    // -----------------------------------------------------------------------
    // 3. Register guest in-process IClassFactory for CLSID_ShellSearchExt
    // -----------------------------------------------------------------------
    DWORD cookie = 0u;
    CHECK(p_co_reg(
        &kCLSID_ShellSearchExt,
        &g_factory,
        F407_CLSCTX_INPROC_SERVER,
        F407_REGCLS_MULTIPLEUSE,
        &cookie) == F407_S_OK);
    CHECK(cookie != 0u);
    CHECK(g_factory.refs == 2);

    // -----------------------------------------------------------------------
    // 4. Positive path: InvokeCommand returns S_OK -> exact CMINVOKECOMMANDINFOA,
    //    ordered Release, returns TRUE (1)
    // -----------------------------------------------------------------------
    {
        reset_case(F407_S_OK, F407_S_OK);
        CHECK(p_by_ord(NULL, NULL) == TRUE);

        CHECK(g_factory.create_calls == 1u);
        CHECK(g_factory.lock_calls == 0u);
        CHECK(g_factory.last_outer == NULL);
        CHECK(g_factory.saw_iid == 1);
        CHECK(guid_eq(&g_factory.last_iid, &kIID_IContextMenu));
        CHECK(g_factory.refs == 2);

        CHECK(g_next_menu == 1u);
        CHECK(g_menus[0].invoke_calls == 1u);
        CHECK(g_menus[0].query_ctx_calls == 0u);
        CHECK(g_menus[0].get_cmd_str_calls == 0u);
        CHECK(g_menus[0].release_calls == 1u);
        CHECK(g_menus[0].refs == 0);
        CHECK(g_menus[0].saw_non_null_pici == 1);
        CHECK(g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].captured_ici.cbSize == 56u);
        CHECK(g_menus[0].captured_ici.fMask == 0u);
        CHECK(g_menus[0].captured_ici.hwnd == NULL);
        CHECK(g_menus[0].captured_ici.lpVerb == NULL);
        CHECK(g_menus[0].captured_ici.lpDirectory == NULL);
        CHECK(g_menus[0].captured_ici.nShow == F407_SW_SHOWNORMAL);
        CHECK(g_menus[0].captured_ici.dwHotKey == 0u);
        CHECK(g_menus[0].captured_ici.hIcon == NULL);
        CHECK(strcmp(g_menus[0].saved_params, kExpectedParams) == 0);

        CHECK(g_event_overflow == 0);
        CHECK(g_event_count == 3u);
        CHECK(g_events[0].kind == EV_CREATE && g_events[0].slot == 0u);
        CHECK(g_events[1].kind == EV_INVOKE && g_events[1].slot == 0u);
        CHECK(g_events[2].kind == EV_RELEASE && g_events[2].slot == 0u);
    }

    // -----------------------------------------------------------------------
    // 5. Positive non-zero HRESULTs (SUCCEEDED(hr) == TRUE): S_FALSE & custom
    // -----------------------------------------------------------------------
    {
        reset_case(F407_S_OK, F407_S_FALSE);
        CHECK(p_by_ord(NULL, NULL) == TRUE);
        CHECK(g_next_menu == 1u);
        CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
        CHECK(g_factory.refs == 2);

        reset_case(F407_S_OK, F407_HR_POS_CUSTOM);
        CHECK(p_by_ord(NULL, NULL) == TRUE);
        CHECK(g_next_menu == 1u);
        CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
        CHECK(g_factory.refs == 2);

        // CreateInstance returning S_FALSE with valid IContextMenu still invokes and releases.
        reset_case(F407_S_FALSE, F407_S_OK);
        CHECK(p_by_ord(NULL, NULL) == TRUE);
        CHECK(g_next_menu == 1u);
        CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
        CHECK(g_factory.refs == 2);
    }

    // -----------------------------------------------------------------------
    // 6. Ignored PCIDLIST_ABSOLUTE inputs: valid, unaligned, and PAGE_NOACCESS
    // -----------------------------------------------------------------------
    {
        unsigned char raw_pidl[16];
        memset(raw_pidl, 0xA5, sizeof(raw_pidl));
        raw_pidl[1] = 0x00;
        raw_pidl[2] = 0x00;
        raw_pidl[5] = 0x00;
        raw_pidl[6] = 0x00;
        unsigned char snap[16];
        memcpy(snap, raw_pidl, sizeof(snap));

        reset_case(F407_S_OK, F407_S_OK);
        CHECK(p_by_ord(raw_pidl + 1, raw_pidl + 5) == TRUE);
        CHECK(memcmp(raw_pidl, snap, sizeof(raw_pidl)) == 0);
        CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);

        BYTE *guard_page = (BYTE *)VirtualAlloc(
            NULL, F407_GUARD_PAGE_SIZE, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
        CHECK(guard_page != NULL);
        reset_case(F407_S_OK, F407_S_OK);
        CHECK(p_by_ord(guard_page + 1, guard_page + 7) == TRUE);
        CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
        CHECK(g_factory.refs == 2);
        CHECK(VirtualFree(guard_page, 0u, MEM_RELEASE));
    }

    // -----------------------------------------------------------------------
    // 7. Failure paths: InvokeCommand failures still Release; CreateInstance
    //    and QI failures skip InvokeCommand and Release
    // -----------------------------------------------------------------------
    {
        const HRESULT invoke_errs[2] = { F407_E_FAIL, F407_E_ACCESSDENIED };
        for (size_t i = 0u; i < 2u; ++i) {
            reset_case(F407_S_OK, invoke_errs[i]);
            CHECK(p_by_ord(NULL, NULL) == FALSE);
            CHECK(g_factory.create_calls == 1u);
            CHECK(g_factory.refs == 2);
            CHECK(g_next_menu == 1u);
            CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
            CHECK(g_menus[0].query_ctx_calls == 0u && g_menus[0].get_cmd_str_calls == 0u);
            CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
            CHECK(g_event_count == 3u);
            CHECK(g_events[0].kind == EV_CREATE && g_events[0].slot == 0u);
            CHECK(g_events[1].kind == EV_INVOKE && g_events[1].slot == 0u);
            CHECK(g_events[2].kind == EV_RELEASE && g_events[2].slot == 0u);
        }

        const HRESULT create_errs[3] = {
            F407_CLASS_E_CLASSNOTAVAIL, F407_E_NOINTERFACE, F407_E_OUTOFMEMORY
        };
        for (size_t i = 0u; i < 3u; ++i) {
            reset_case(create_errs[i], F407_S_OK);
            CHECK(p_by_ord(NULL, NULL) == FALSE);
            CHECK(g_factory.create_calls == 1u);
            CHECK(g_factory.last_outer == NULL);
            CHECK(guid_eq(&g_factory.last_iid, &kIID_IContextMenu));
            CHECK(g_factory.refs == 2);
            CHECK(g_next_menu == 0u);
            CHECK(g_event_count == 0u);
        }

        // Factory refuses IID_IClassFactory QI -> CoCreateInstance fails cleanly.
        reset_case(F407_S_OK, F407_S_OK);
        g_cfg.refuse_factory_qi = 1;
        CHECK(p_by_ord(NULL, NULL) == FALSE);
        CHECK(g_factory.create_calls == 0u);
        CHECK(g_factory.refs == 2);
        CHECK(g_next_menu == 0u);
        CHECK(g_event_count == 0u);
    }

    // -----------------------------------------------------------------------
    // 8. Reentrancy: no locks held across InvokeCommand, per-call stack state
    // -----------------------------------------------------------------------
    {
        reset_case(F407_S_OK, F407_S_OK);
        g_cfg.reenter = 1;
        g_cfg.reenter_inner_invoke_hr = F407_S_OK;
        CHECK(p_by_ord(NULL, NULL) == TRUE);

        CHECK(g_factory.create_calls == 2u);
        CHECK(g_factory.refs == 2);
        CHECK(g_next_menu == 2u);
        CHECK(g_menus[0].invoke_calls == 1u && g_menus[0].ici_valid == 1);
        CHECK(g_menus[0].reenter_inner_ok == TRUE);
        CHECK(g_menus[0].post_reenter_ici_intact == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
        CHECK(g_menus[1].invoke_calls == 1u && g_menus[1].ici_valid == 1);
        CHECK(g_menus[1].release_calls == 1u && g_menus[1].refs == 0);

        CHECK(g_event_overflow == 0);
        CHECK(g_event_count == 6u);
        CHECK(g_events[0].kind == EV_CREATE && g_events[0].slot == 0u);
        CHECK(g_events[1].kind == EV_INVOKE && g_events[1].slot == 0u);
        CHECK(g_events[2].kind == EV_CREATE && g_events[2].slot == 1u);
        CHECK(g_events[3].kind == EV_INVOKE && g_events[3].slot == 1u);
        CHECK(g_events[4].kind == EV_RELEASE && g_events[4].slot == 1u);
        CHECK(g_events[5].kind == EV_RELEASE && g_events[5].slot == 0u);

        // Nested failure: inner InvokeCommand fails (FALSE) while outer succeeds (TRUE).
        reset_case(F407_S_OK, F407_S_OK);
        g_cfg.reenter = 1;
        g_cfg.reenter_inner_invoke_hr = F407_E_FAIL;
        CHECK(p_by_ord(NULL, NULL) == TRUE);
        CHECK(g_next_menu == 2u);
        CHECK(g_menus[0].reenter_inner_ok == FALSE);
        CHECK(g_menus[0].post_reenter_ici_intact == 1);
        CHECK(g_menus[0].release_calls == 1u && g_menus[0].refs == 0);
        CHECK(g_menus[1].release_calls == 1u && g_menus[1].refs == 0);
        CHECK(g_factory.refs == 2);
    }

    // -----------------------------------------------------------------------
    // 9. Revoke registration: factory released cleanly, calls fail again
    // -----------------------------------------------------------------------
    CHECK(p_co_revoke(cookie) == F407_S_OK);
    CHECK(g_factory.refs == 1);

    reset_case(F407_S_OK, F407_S_OK);
    CHECK(p_by_ord(NULL, NULL) == FALSE);
    CHECK(g_factory.create_calls == 0u);
    CHECK(g_next_menu == 0u);

    p_co_uninit();
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(shell32));
    puts("PASS zero_find407");
    return 0;
}
