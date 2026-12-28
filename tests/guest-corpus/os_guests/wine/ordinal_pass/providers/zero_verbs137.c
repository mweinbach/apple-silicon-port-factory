// Dynamic Win64 guest checks for windows.storage.dll registry-backed shell verb
// and folder-type command provider exports:
//   - GetRegDataDrivenCommand                (Win11 #223, RVA 0x1A3E50)
//   - GetRegDataDrivenCommandWithAssociation (Win11 #224, RVA 0x1A3F50)
//   - GetCommandProviderForFolderType        (Win11 #213, RVA 0x51BC40)
// ABI and behavior verified read-only against retail x64 windows.storage.dll
// 10.0.26100.863 and matching Windows.Storage.pdb.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                        \
    type p##name = (type)(void *)GetProcAddress((lib), #name);      \
    CHECK(p##name != NULL)

#define G_GUARD_STRIDE          0x4000u
#define G_KEY_READ              0x00020019u
#define G_KEY_ALL_ACCESS        0x000F003Fu
#define G_CLSCTX_INPROC_SERVER  0x1u
#define G_REGCLS_MULTIPLEUSE    0x1u

#define G_S_OK                  ((HRESULT)0x00000000L)
#define G_S_FALSE               ((HRESULT)0x00000001L)
#define G_E_PENDING             ((HRESULT)0x8000000AL)
#define G_E_NOTIMPL             ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE         ((HRESULT)0x80004002L)
#define G_E_POINTER             ((HRESULT)0x80004003L)
#define G_E_FAIL                ((HRESULT)0x80004005L)
#define G_E_ACCESSDENIED        ((HRESULT)0x80070005L)
#define G_E_INVALIDARG          ((HRESULT)0x80070057L)
#define G_HRESULT_FILE_NOT_FOUND ((HRESULT)0x80070002L)

#define G_ECF_DEFAULT           0x0000u
#define G_ECF_HASSUBCOMMANDS    0x0001u
#define G_ECF_ISSEPARATOR       0x0008u
#define G_ECF_HASLUASHIELD      0x0010u

#define G_ECS_ENABLED           0x0000u
#define G_ECS_DISABLED          0x0001u
#define G_ECS_HIDDEN            0x0002u

#define G_CMDPOS_BEFORE         1u

#define G_ASSOCQUERY_DIRECT_VALUE       0x010F0000u
#define G_ASSOCQUERY_INDIRECT_STRING    0x01170001u
#define G_ASSOCQUERY_APP_DISPLAY_NAME   0x02170008u
#define G_ASSOCQUERY_APP_ICON_REF       0x0207001Bu
#define G_ASSOCQUERY_APP_ID             0x00070005u
#define G_ASSOCQUERY_APP_PUBLISHER      0x0217001Fu

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iobjectwithsite = {
    0xFC4801A3u, 0x2BA9u, 0x11CFu, {0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52}};
static const GUID k_iid_iobjectwithselection = {
    0x1C9CD5BBu, 0x98E9u, 0x4491u, {0xA6, 0x0F, 0x31, 0xAA, 0xCC, 0x72, 0xB8, 0x3C}};
static const GUID k_iid_iobjectwithassocelem = {
    0xE157C3A1u, 0xA532u, 0x4DE2u, {0x94, 0x80, 0x14, 0x52, 0xB7, 0x42, 0x6E, 0xEE}};
static const GUID k_iid_iexplorercommand = {
    0xA08CE4D0u, 0xFA25u, 0x44ABu, {0xB5, 0x7C, 0xC7, 0xB1, 0xC3, 0x23, 0xE0, 0xB9}};
static const GUID k_iid_iexplorercommand2 = {
    0xD51836B4u, 0x8B5Au, 0x4E11u, {0x8F, 0x97, 0xD4, 0x89, 0xBD, 0x4B, 0x28, 0xC0}};
static const GUID k_iid_iregdatadrivencommand = {
    0x697D9B7Bu, 0xA001u, 0x4CDDu, {0x8B, 0xE8, 0xEB, 0x78, 0x74, 0xB5, 0xB9, 0x56}};
static const GUID k_iid_ihandlerinfo = {
    0x997706EFu, 0xF880u, 0x453Bu, {0x81, 0x18, 0x39, 0xE1, 0xA2, 0xD2, 0x65, 0x5A}};
static const GUID k_iid_ihandlerinfo2 = {
    0x31CCA04Cu, 0x04D3u, 0x4EA9u, {0x90, 0xDE, 0x97, 0xB1, 0x5E, 0x87, 0xA5, 0x32}};
static const GUID k_iid_iserviceprovider = {
    0x6D5140C1u, 0x7436u, 0x11CEu, {0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA}};
static const GUID k_iid_iexplorercommandwithbg = {
    0x9607D266u, 0x5F60u, 0x49CFu, {0xBB, 0x1A, 0x8F, 0xD2, 0x02, 0x8B, 0x03, 0x7E}};
static const GUID k_iid_iexplorercommandprovider = {
    0x64961751u, 0x0835u, 0x43C0u, {0x8F, 0xFE, 0xD5, 0x76, 0x86, 0x53, 0x0E, 0x64}};
static const GUID k_iid_ienumexplorercommand = {
    0xA88826F8u, 0x186Fu, 0x4987u, {0xAA, 0xDE, 0xEA, 0x0C, 0xEF, 0x8F, 0xBF, 0xE8}};
static const GUID k_iid_iobjectwithregkey = {
    0xD960050Cu, 0xF4E1u, 0x4294u, {0xAC, 0x4B, 0x59, 0x89, 0x13, 0x60, 0x59, 0x23}};
static const GUID k_iid_iexplorercommandstate = {
    0xBDDACB60u, 0x7657u, 0x47AEu, {0x84, 0x45, 0xD2, 0x3E, 0x1A, 0xCF, 0x82, 0xAE}};
static const GUID k_iid_iinitializecommand = {
    0x85075ACFu, 0x231Fu, 0x40EAu, {0x96, 0x10, 0xD2, 0x6B, 0x7B, 0x58, 0xF6, 0x38}};
static const GUID k_iid_iexecutecommand = {
    0x7F9185B0u, 0xCB92u, 0x43C5u, {0x80, 0xA9, 0x92, 0x27, 0x7A, 0x4F, 0x7B, 0x54}};
static const GUID k_iid_ihandleractivationhost = {
    0x35094A87u, 0x8BB1u, 0x4237u, {0x96, 0xC6, 0xC4, 0x17, 0xEE, 0xBD, 0xB0, 0x78}};
static const GUID k_iid_iassocelem = {
    0xD8F6AD5Bu, 0xB44Fu, 0x4BCCu, {0x88, 0xFD, 0xEB, 0x34, 0x73, 0xDB, 0x75, 0x02}};
static const GUID k_iid_ifolderview = {
    0xCDE725B0u, 0xCCC9u, 0x4519u, {0x91, 0x7E, 0x32, 0x5D, 0x72, 0xFA, 0xB4, 0xCE}};
static const GUID k_iid_ishellitemarray = {
    0xB63EA76Du, 0x1F85u, 0x456Fu, {0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B}};

static const GUID k_canon_guid = {
    0xA1111111u, 0x2222u, 0x3333u, {0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x13, 0x70}};
static const GUID k_pos_guid = {
    0xB2222222u, 0x3333u, 0x4444u, {0x55, 0x55, 0x66, 0x66, 0x66, 0x66, 0x13, 0x71}};
static const GUID k_ae_canon_guid = {
    0xC3333333u, 0x4444u, 0x5555u, {0x66, 0x66, 0x77, 0x77, 0x77, 0x77, 0x13, 0x72}};
static const GUID k_clsid_delegate = {
    0xD4444444u, 0x5555u, 0x6666u, {0x77, 0x77, 0x88, 0x88, 0x88, 0x88, 0x13, 0x73}};
static const GUID k_clsid_state = {
    0xD5555555u, 0x6666u, 0x7777u, {0x88, 0x88, 0x99, 0x99, 0x99, 0x99, 0x13, 0x74}};
static const GUID k_ft_child = {
    0xE1111111u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x13, 0x75}};
static const GUID k_ft_task0 = {
    0xE3333333u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x13, 0x77}};
static const GUID k_ft_task_u = {
    0xE4444444u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x13, 0x78}};

// Export function pointer types
typedef HRESULT (WINAPI *pfn_GetRegDataDrivenCommand)(
    void *, HKEY, LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_GetRegDataDrivenCommandWithAssociation)(
    void *, void *, HKEY, LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_GetCommandProviderForFolderType)(
    const GUID *, void **);

// Registry & OLE function pointer types
typedef LONG (WINAPI *pfn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_RegCloseKey)(HKEY);

typedef HRESULT (WINAPI *pfn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *pfn_CoUninitialize)(void);
typedef void *  (WINAPI *pfn_CoTaskMemAlloc)(SIZE_T);
typedef void    (WINAPI *pfn_CoTaskMemFree)(void *);
typedef HRESULT (WINAPI *pfn_CoRegisterClassObject)(
    const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_CoRevokeClassObject)(DWORD);

static pfn_CoTaskMemAlloc g_CoTaskMemAlloc = NULL;
static pfn_CoTaskMemFree  g_CoTaskMemFree  = NULL;
static pfn_RegCreateKeyExW g_RegCreateKeyExW = NULL;
static pfn_RegSetValueExW  g_RegSetValueExW  = NULL;
static pfn_RegCloseKey     g_RegCloseKey     = NULL;

// COM vtable method types
typedef HRESULT (WINAPI *pfn_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_addref)(void *);
typedef ULONG   (WINAPI *pfn_release)(void *);
typedef HRESULT (WINAPI *pfn_cmd_str)(void *, void *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_cmd_guid)(void *, GUID *);
typedef HRESULT (WINAPI *pfn_cmd_state)(void *, void *, BOOL, DWORD *);
typedef HRESULT (WINAPI *pfn_cmd_invoke)(void *, void *, void *);
typedef HRESULT (WINAPI *pfn_cmd_flags)(void *, DWORD *);
typedef HRESULT (WINAPI *pfn_cmd_enum)(void *, void **);
typedef HRESULT (WINAPI *pfn_rdc_getkn)(void *, HKEY *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_rdc_getpos)(void *, DWORD *, GUID *);
typedef HRESULT (WINAPI *pfn_ows_set)(void *, void *);
typedef HRESULT (WINAPI *pfn_ows_get)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_hi_str)(void *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_sp_qs)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_prov_getcmds)(void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_prov_getcmd)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_enum_next)(void *, ULONG, void **, ULONG *);
typedef HRESULT (WINAPI *pfn_enum_skip)(void *, ULONG);
typedef HRESULT (WINAPI *pfn_enum_reset)(void *);
typedef HRESULT (WINAPI *pfn_enum_clone)(void *, void **);
typedef HRESULT (WINAPI *pfn_regkey_set)(void *, HKEY);
typedef HRESULT (WINAPI *pfn_regkey_get)(void *, REGSAM, HKEY *);

static inline void **vtbl_of(void *obj) { return *(void ***)obj; }

static HRESULT call_qi(void *o, const GUID *iid, void **out) {
    return ((pfn_qi)vtbl_of(o)[0])(o, iid, out);
}
static ULONG call_release(void *o) {
    return ((pfn_release)vtbl_of(o)[2])(o);
}

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static LPWSTR dup_cotask_w(const wchar_t *s) {
    SIZE_T n = (wcslen(s) + 1) * sizeof(wchar_t);
    LPWSTR p = (LPWSTR)g_CoTaskMemAlloc(n);
    if (p) memcpy(p, s, n);
    return p;
}

static int reg_write_sz(HKEY root, const wchar_t *subkey, const wchar_t *name, const wchar_t *val) {
    HKEY hk = NULL;
    LONG rc = g_RegCreateKeyExW(root, subkey, 0, NULL, 0, G_KEY_ALL_ACCESS, NULL, &hk, NULL);
    if (rc != ERROR_SUCCESS || !hk) return 0;
    DWORD cb = (DWORD)((wcslen(val) + 1) * sizeof(wchar_t));
    rc = g_RegSetValueExW(hk, name, 0, REG_SZ, (const BYTE *)val, cb);
    g_RegCloseKey(hk);
    return rc == ERROR_SUCCESS;
}

static int reg_write_dword(HKEY root, const wchar_t *subkey, const wchar_t *name, DWORD val) {
    HKEY hk = NULL;
    LONG rc = g_RegCreateKeyExW(root, subkey, 0, NULL, 0, G_KEY_ALL_ACCESS, NULL, &hk, NULL);
    if (rc != ERROR_SUCCESS || !hk) return 0;
    rc = g_RegSetValueExW(hk, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(DWORD));
    g_RegCloseKey(hk);
    return rc == ERROR_SUCCESS;
}

// ---------------------------------------------------------------------------
// Guest COM mock 1: IExplorerCommand + IInitializeCommand + IExecuteCommand
// ---------------------------------------------------------------------------

typedef struct guest_delegate {
    void **vtbl_cmd;
    void **vtbl_init;
    void **vtbl_exec;
    LONG refs;
    int init_calls;
    int invoke_calls;
    int exec_calls;
    int show_cmd_seen;
    DWORD reentered_flags;
    void *reenter_target;
} guest_delegate;

static HRESULT WINAPI gd_qi(void *self, const GUID *riid, void **ppv) {
    guest_delegate *g = (guest_delegate *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iexplorercommand)) {
        g->refs++;
        *ppv = &g->vtbl_cmd;
        return G_S_OK;
    }
    if (guid_eq(riid, &k_iid_iinitializecommand)) {
        g->refs++;
        *ppv = &g->vtbl_init;
        return G_S_OK;
    }
    if (guid_eq(riid, &k_iid_iexecutecommand)) {
        g->refs++;
        *ppv = &g->vtbl_exec;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gd_addref(void *self) { return (ULONG)(++((guest_delegate *)self)->refs); }
static ULONG WINAPI gd_release(void *self) { return (ULONG)(--((guest_delegate *)self)->refs); }

static HRESULT WINAPI gd_init_qi(void *self, const GUID *riid, void **ppv) {
    return gd_qi((char *)self - offsetof(guest_delegate, vtbl_init), riid, ppv);
}
static ULONG WINAPI gd_init_addref(void *self) {
    return gd_addref((char *)self - offsetof(guest_delegate, vtbl_init));
}
static ULONG WINAPI gd_init_release(void *self) {
    return gd_release((char *)self - offsetof(guest_delegate, vtbl_init));
}

static HRESULT WINAPI gd_exec_qi(void *self, const GUID *riid, void **ppv) {
    return gd_qi((char *)self - offsetof(guest_delegate, vtbl_exec), riid, ppv);
}
static ULONG WINAPI gd_exec_addref(void *self) {
    return gd_addref((char *)self - offsetof(guest_delegate, vtbl_exec));
}
static ULONG WINAPI gd_exec_release(void *self) {
    return gd_release((char *)self - offsetof(guest_delegate, vtbl_exec));
}

static HRESULT WINAPI gd_get_title(void *self, void *psia, LPWSTR *out) {
    (void)self;
    (void)psia;
    if (!out) return G_E_POINTER;
    *out = dup_cotask_w(L"GuestDelegateTitle137");
    return *out ? G_S_OK : G_E_FAIL;
}
static HRESULT WINAPI gd_notimpl_str(void *self, void *psia, LPWSTR *out) {
    (void)self;
    (void)psia;
    if (out) *out = NULL;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gd_get_canon(void *self, GUID *g) {
    (void)self;
    (void)g;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gd_get_state(void *self, void *psia, BOOL slow, DWORD *out) {
    (void)self;
    (void)psia;
    (void)slow;
    if (!out) return G_E_POINTER;
    *out = G_ECS_ENABLED;
    return G_S_OK;
}
static HRESULT WINAPI gd_invoke(void *self, void *psia, void *pbc) {
    guest_delegate *g = (guest_delegate *)self;
    (void)psia;
    (void)pbc;
    g->invoke_calls++;
    // Callback reentry into RegDataDrivenCommand::GetFlags while Invoke is active.
    if (g->reenter_target) {
        DWORD fl = 0;
        if (((pfn_cmd_flags)vtbl_of(g->reenter_target)[9])(g->reenter_target, &fl) == G_S_OK) {
            g->reentered_flags = fl;
        }
    }
    return G_S_OK;
}
static HRESULT WINAPI gd_get_flags(void *self, DWORD *out) {
    (void)self;
    if (!out) return G_E_POINTER;
    *out = 0x40u;
    return G_S_OK;
}
static HRESULT WINAPI gd_enum_sub(void *self, void **out) {
    (void)self;
    if (out) *out = NULL;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gd_initialize(void *self, LPCWSTR name, void *bag) {
    guest_delegate *g = (guest_delegate *)((char *)self - offsetof(guest_delegate, vtbl_init));
    if (name && bag) g->init_calls++;
    return G_S_OK;
}
static HRESULT WINAPI gd_exec_noop(void *self, UINT64 arg) {
    (void)self;
    (void)arg;
    return G_S_OK;
}
static HRESULT WINAPI gd_exec_set_show(void *self, int nShow) {
    guest_delegate *g = (guest_delegate *)((char *)self - offsetof(guest_delegate, vtbl_exec));
    g->show_cmd_seen = nShow;
    return G_S_OK;
}
static HRESULT WINAPI gd_exec_execute(void *self) {
    guest_delegate *g = (guest_delegate *)((char *)self - offsetof(guest_delegate, vtbl_exec));
    g->exec_calls++;
    return G_S_OK;
}

static void *g_gd_cmd_vtbl[11] = {
    (void *)gd_qi, (void *)gd_addref, (void *)gd_release,
    (void *)gd_get_title, (void *)gd_notimpl_str, (void *)gd_notimpl_str,
    (void *)gd_get_canon, (void *)gd_get_state, (void *)gd_invoke,
    (void *)gd_get_flags, (void *)gd_enum_sub,
};
static void *g_gd_init_vtbl[4] = {
    (void *)gd_init_qi, (void *)gd_init_addref, (void *)gd_init_release, (void *)gd_initialize,
};
static void *g_gd_exec_vtbl[10] = {
    (void *)gd_exec_qi, (void *)gd_exec_addref, (void *)gd_exec_release,
    (void *)gd_exec_noop, (void *)gd_exec_noop, (void *)gd_exec_noop,
    (void *)gd_exec_set_show, (void *)gd_exec_noop, (void *)gd_exec_noop,
    (void *)gd_exec_execute,
};

// ---------------------------------------------------------------------------
// Guest COM mock 2: IExplorerCommandState + reusable IClassFactory
// ---------------------------------------------------------------------------

typedef struct guest_state_handler {
    void **vtbl;
    LONG refs;
    int calls;
} guest_state_handler;

static HRESULT WINAPI gsh_qi(void *self, const GUID *riid, void **ppv) {
    guest_state_handler *s = (guest_state_handler *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iexplorercommandstate)) {
        s->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gsh_addref(void *self) { return (ULONG)(++((guest_state_handler *)self)->refs); }
static ULONG WINAPI gsh_release(void *self) { return (ULONG)(--((guest_state_handler *)self)->refs); }
static HRESULT WINAPI gsh_get_state(void *self, void *psia, BOOL slow, DWORD *out) {
    guest_state_handler *s = (guest_state_handler *)self;
    (void)psia;
    (void)slow;
    if (!out) return G_E_POINTER;
    s->calls++;
    *out = 0x08u; // ECS_CHECKBOX
    return G_S_OK;
}
static void *g_gsh_vtbl[4] = {
    (void *)gsh_qi, (void *)gsh_addref, (void *)gsh_release, (void *)gsh_get_state,
};

typedef struct guest_factory {
    void **vtbl;
    LONG refs;
    void *target;
} guest_factory;

static HRESULT WINAPI gf_qi(void *self, const GUID *riid, void **ppv) {
    guest_factory *f = (guest_factory *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        f->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gf_addref(void *self) { return (ULONG)(++((guest_factory *)self)->refs); }
static ULONG WINAPI gf_release(void *self) { return (ULONG)(--((guest_factory *)self)->refs); }
static HRESULT WINAPI gf_create(void *self, void *outer, const GUID *riid, void **ppv) {
    guest_factory *f = (guest_factory *)self;
    (void)outer;
    return call_qi(f->target, riid, ppv);
}
static HRESULT WINAPI gf_lock(void *self, BOOL lock) {
    (void)self;
    (void)lock;
    return G_S_OK;
}
static void *g_gf_vtbl[5] = {
    (void *)gf_qi, (void *)gf_addref, (void *)gf_release, (void *)gf_create, (void *)gf_lock,
};

// ---------------------------------------------------------------------------
// Guest COM mock 3: IAssociationElement
// ---------------------------------------------------------------------------

typedef struct guest_assoc_elem {
    void **vtbl;
    LONG refs;
} guest_assoc_elem;

static HRESULT WINAPI gae_qi(void *self, const GUID *riid, void **ppv) {
    guest_assoc_elem *a = (guest_assoc_elem *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iassocelem)) {
        a->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gae_addref(void *self) { return (ULONG)(++((guest_assoc_elem *)self)->refs); }
static ULONG WINAPI gae_release(void *self) { return (ULONG)(--((guest_assoc_elem *)self)->refs); }
static HRESULT WINAPI gae_query_str(void *self, DWORD query, LPCWSTR extra, LPWSTR *out) {
    (void)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (query == G_ASSOCQUERY_APP_DISPLAY_NAME) {
        *out = dup_cotask_w(L"GuestApp137");
        return G_S_OK;
    }
    if (query == G_ASSOCQUERY_APP_PUBLISHER) {
        *out = dup_cotask_w(L"GuestPublisher137");
        return G_S_OK;
    }
    if (query == G_ASSOCQUERY_APP_ICON_REF) {
        *out = dup_cotask_w(L"guest.dll,-7");
        return G_S_OK;
    }
    if (query == G_ASSOCQUERY_APP_ID) {
        *out = dup_cotask_w(L"Guest.Verbs137.App");
        return G_S_OK;
    }
    if (query == G_ASSOCQUERY_INDIRECT_STRING && extra && wcscmp(extra, L"MUIVerb") == 0) {
        *out = dup_cotask_w(L"GuestAssocVerbTitle");
        return G_S_OK;
    }
    return G_HRESULT_FILE_NOT_FOUND;
}
static HRESULT WINAPI gae_query_dword(void *self, DWORD query, LPCWSTR extra, DWORD *out) {
    (void)self;
    (void)query;
    (void)extra;
    (void)out;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gae_query_guid(void *self, DWORD query, LPCWSTR extra, GUID *out) {
    (void)self;
    if (!out) return G_E_POINTER;
    if (query == G_ASSOCQUERY_DIRECT_VALUE && extra && wcscmp(extra, L"CanonicalName") == 0) {
        *out = k_ae_canon_guid;
        return G_S_OK;
    }
    return G_HRESULT_FILE_NOT_FOUND;
}
static void *g_gae_vtbl[6] = {
    (void *)gae_qi, (void *)gae_addref, (void *)gae_release,
    (void *)gae_query_str, (void *)gae_query_dword, (void *)gae_query_guid,
};

// ---------------------------------------------------------------------------
// Guest COM mock 4: IServiceProvider + IHandlerActivationHost (deny site)
// ---------------------------------------------------------------------------

typedef struct guest_deny_site {
    void **vtbl_sp;
    void **vtbl_host;
    LONG refs;
    int before_calls;
} guest_deny_site;

static HRESULT WINAPI gds_qi(void *self, const GUID *riid, void **ppv) {
    guest_deny_site *s = (guest_deny_site *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iserviceprovider)) {
        s->refs++;
        *ppv = &s->vtbl_sp;
        return G_S_OK;
    }
    if (guid_eq(riid, &k_iid_ihandleractivationhost)) {
        s->refs++;
        *ppv = &s->vtbl_host;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gds_addref(void *self) { return (ULONG)(++((guest_deny_site *)self)->refs); }
static ULONG WINAPI gds_release(void *self) { return (ULONG)(--((guest_deny_site *)self)->refs); }
static HRESULT WINAPI gds_qs(void *self, const GUID *sid, const GUID *riid, void **ppv) {
    if (!sid || !riid || !ppv) return G_E_POINTER;
    if (guid_eq(sid, &k_iid_ihandleractivationhost)) return gds_qi(self, riid, ppv);
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static HRESULT WINAPI gds_h_qi(void *self, const GUID *riid, void **ppv) {
    return gds_qi((char *)self - offsetof(guest_deny_site, vtbl_host), riid, ppv);
}
static ULONG WINAPI gds_h_addref(void *self) {
    return gds_addref((char *)self - offsetof(guest_deny_site, vtbl_host));
}
static ULONG WINAPI gds_h_release(void *self) {
    return gds_release((char *)self - offsetof(guest_deny_site, vtbl_host));
}
static HRESULT WINAPI gds_before_cci(void *self, const GUID *clsid, void *psia, void *hi) {
    guest_deny_site *s = (guest_deny_site *)((char *)self - offsetof(guest_deny_site, vtbl_host));
    (void)clsid;
    (void)psia;
    (void)hi;
    s->before_calls++;
    return G_E_ACCESSDENIED;
}
static void *g_gds_sp_vtbl[4] = {
    (void *)gds_qi, (void *)gds_addref, (void *)gds_release, (void *)gds_qs,
};
static void *g_gds_host_vtbl[4] = {
    (void *)gds_h_qi, (void *)gds_h_addref, (void *)gds_h_release, (void *)gds_before_cci,
};

// ---------------------------------------------------------------------------
// Guest COM mock 5: IShellItemArray + IServiceProvider/IFolderView site
// ---------------------------------------------------------------------------

typedef struct guest_item_array {
    void **vtbl;
    LONG refs;
    DWORD count;
} guest_item_array;

static HRESULT WINAPI gia_qi(void *self, const GUID *riid, void **ppv) {
    guest_item_array *a = (guest_item_array *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ishellitemarray)) {
        a->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gia_addref(void *self) { return (ULONG)(++((guest_item_array *)self)->refs); }
static ULONG WINAPI gia_release(void *self) { return (ULONG)(--((guest_item_array *)self)->refs); }
static HRESULT WINAPI gia_notimpl(void *self) { (void)self; return G_E_NOTIMPL; }
static HRESULT WINAPI gia_get_attrs(void *self, DWORD mode, DWORD mask, DWORD *out) {
    (void)self;
    (void)mode;
    if (!out) return G_E_POINTER;
    *out = mask & 0x00400000u; // SFGAO_STREAM (file -> state 3)
    return G_S_OK;
}
static HRESULT WINAPI gia_get_count(void *self, DWORD *out) {
    if (!out) return G_E_POINTER;
    *out = ((guest_item_array *)self)->count;
    return G_S_OK;
}
static void *g_gia_vtbl[9] = {
    (void *)gia_qi, (void *)gia_addref, (void *)gia_release,
    (void *)gia_notimpl, (void *)gia_notimpl, (void *)gia_notimpl,
    (void *)gia_get_attrs, (void *)gia_get_count, (void *)gia_notimpl,
};

typedef struct guest_view_site {
    void **vtbl_sp;
    void **vtbl_fv;
    LONG refs;
    guest_item_array *psia;
} guest_view_site;

static HRESULT WINAPI gvs_qi(void *self, const GUID *riid, void **ppv) {
    guest_view_site *s = (guest_view_site *)self;
    if (!ppv || !riid) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iserviceprovider)) {
        s->refs++;
        *ppv = &s->vtbl_sp;
        return G_S_OK;
    }
    if (guid_eq(riid, &k_iid_ifolderview)) {
        s->refs++;
        *ppv = &s->vtbl_fv;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gvs_addref(void *self) { return (ULONG)(++((guest_view_site *)self)->refs); }
static ULONG WINAPI gvs_release(void *self) { return (ULONG)(--((guest_view_site *)self)->refs); }
static HRESULT WINAPI gvs_qs(void *self, const GUID *sid, const GUID *riid, void **ppv) {
    if (!sid || !riid || !ppv) return G_E_POINTER;
    if (guid_eq(sid, &k_iid_ifolderview)) return gvs_qi(self, riid, ppv);
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static HRESULT WINAPI gvs_fv_qi(void *self, const GUID *riid, void **ppv) {
    return gvs_qi((char *)self - offsetof(guest_view_site, vtbl_fv), riid, ppv);
}
static ULONG WINAPI gvs_fv_addref(void *self) {
    return gvs_addref((char *)self - offsetof(guest_view_site, vtbl_fv));
}
static ULONG WINAPI gvs_fv_release(void *self) {
    return gvs_release((char *)self - offsetof(guest_view_site, vtbl_fv));
}
static HRESULT WINAPI gvs_fv_notimpl(void *self) { (void)self; return G_E_NOTIMPL; }
static HRESULT WINAPI gvs_fv_item_count(void *self, UINT flags, int *pc) {
    guest_view_site *s = (guest_view_site *)((char *)self - offsetof(guest_view_site, vtbl_fv));
    (void)flags;
    if (!pc) return G_E_POINTER;
    *pc = (int)s->psia->count;
    return G_S_OK;
}
static HRESULT WINAPI gvs_fv_items(void *self, UINT flags, const GUID *riid, void **ppv) {
    guest_view_site *s = (guest_view_site *)((char *)self - offsetof(guest_view_site, vtbl_fv));
    (void)flags;
    return call_qi(s->psia, riid, ppv);
}
static void *g_gvs_sp_vtbl[4] = {
    (void *)gvs_qi, (void *)gvs_addref, (void *)gvs_release, (void *)gvs_qs,
};
static void *g_gvs_fv_vtbl[9] = {
    (void *)gvs_fv_qi, (void *)gvs_fv_addref, (void *)gvs_fv_release,
    (void *)gvs_fv_notimpl, (void *)gvs_fv_notimpl, (void *)gvs_fv_notimpl,
    (void *)gvs_fv_notimpl, (void *)gvs_fv_item_count, (void *)gvs_fv_items,
};

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ws != NULL && adv != NULL && ole != NULL);

    GET(ws, pfn_GetRegDataDrivenCommand, GetRegDataDrivenCommand);
    GET(ws, pfn_GetRegDataDrivenCommandWithAssociation, GetRegDataDrivenCommandWithAssociation);
    GET(ws, pfn_GetCommandProviderForFolderType, GetCommandProviderForFolderType);

    GET(adv, pfn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, pfn_RegOpenKeyExW, RegOpenKeyExW);
    GET(adv, pfn_RegSetValueExW, RegSetValueExW);
    GET(adv, pfn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, pfn_RegCloseKey, RegCloseKey);
    g_RegCreateKeyExW = pRegCreateKeyExW;
    g_RegSetValueExW = pRegSetValueExW;
    g_RegCloseKey = pRegCloseKey;

    GET(ole, pfn_CoInitializeEx, CoInitializeEx);
    GET(ole, pfn_CoUninitialize, CoUninitialize);
    GET(ole, pfn_CoTaskMemAlloc, CoTaskMemAlloc);
    GET(ole, pfn_CoTaskMemFree, CoTaskMemFree);
    GET(ole, pfn_CoRegisterClassObject, CoRegisterClassObject);
    GET(ole, pfn_CoRevokeClassObject, CoRevokeClassObject);
    g_CoTaskMemAlloc = pCoTaskMemAlloc;
    g_CoTaskMemFree = pCoTaskMemFree;

    // -----------------------------------------------------------------------
    // 0. Direct candidate probe first (immediate ABI + null-guard check)
    // -----------------------------------------------------------------------
    {
        void *probe = (void *)(uintptr_t)0x1234u;
        CHECK(pGetRegDataDrivenCommand(NULL, NULL, L"Open", &k_iid_iexplorercommand, NULL) == G_E_POINTER);
        CHECK(pGetRegDataDrivenCommandWithAssociation(NULL, NULL, NULL, L"Open", &k_iid_iexplorercommand, NULL) == G_E_POINTER);
        CHECK(pGetCommandProviderForFolderType(&k_ft_child, NULL) == G_E_POINTER);
        CHECK(pGetCommandProviderForFolderType(NULL, &probe) == G_E_POINTER);
        CHECK(probe == NULL);
    }

    CHECK(pCoInitializeEx(NULL, 0) >= 0);

    // Prepare two-page guard region (RW page followed by PAGE_NOACCESS page).
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *boundary = pages + G_GUARD_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(boundary, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    DWORD pid = GetCurrentProcessId();
    wchar_t root[128];
    wchar_t sub[256];
    swprintf(root, 128, L"Software\\PortFactoryGuest\\Verbs137_%lu", (unsigned long)pid);
    pRegDeleteTreeW(HKEY_CURRENT_USER, root);

    // -----------------------------------------------------------------------
    // 1. Guard-page & negative input checks on all 3 exports
    // -----------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0x5678u;
        CHECK(pGetRegDataDrivenCommand(NULL, HKEY_CURRENT_USER, L"Open", &k_iid_iexplorercommand, (void **)(boundary - 4)) == G_E_POINTER);
        CHECK(pGetRegDataDrivenCommand(NULL, HKEY_CURRENT_USER, L"Open", (const GUID *)(boundary - 8), &out) == G_E_POINTER);
        CHECK(out == NULL);
        // Unterminated string crossing into PAGE_NOACCESS.
        wchar_t *bad_name = (wchar_t *)(boundary - 4);
        bad_name[0] = L'A';
        bad_name[1] = L'B';
        CHECK(pGetRegDataDrivenCommand(NULL, HKEY_CURRENT_USER, bad_name, &k_iid_iexplorercommand, &out) == G_E_POINTER);
        CHECK(pGetRegDataDrivenCommand(NULL, HKEY_CURRENT_USER, L"", &k_iid_iexplorercommand, &out) == G_E_INVALIDARG);
        // Guard-page site & association element pointers.
        CHECK(pGetRegDataDrivenCommand(boundary - 4, HKEY_CURRENT_USER, L"Open", &k_iid_iexplorercommand, &out) == G_E_POINTER);
        CHECK(pGetRegDataDrivenCommandWithAssociation(NULL, boundary - 4, HKEY_CURRENT_USER, L"Open", &k_iid_iexplorercommand, &out) == G_E_POINTER);
        // Guard-page ftid / ppv on GetCommandProviderForFolderType.
        CHECK(pGetCommandProviderForFolderType((const GUID *)(boundary - 8), &out) == G_E_POINTER);
        CHECK(pGetCommandProviderForFolderType(&k_ft_child, (void **)(boundary - 4)) == G_E_POINTER);
    }

    // -----------------------------------------------------------------------
    // 2. Positive registry-backed GetRegDataDrivenCommand + COM identity +
    //    private HKEY duplication + unaligned buffers + subcommands + separator
    // -----------------------------------------------------------------------
    swprintf(sub, 256, L"%ls\\shell\\OpenVerb", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"MUIVerb", L"Open Guest Verbs137"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"Icon", L"shell32.dll,-42"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"Description", L"Guest Tooltip"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"MUIVerbInfo", L"Guest Extended Info"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"DescriptionTitle", L"Guest Tip Title"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"CanonicalName", L"{A1111111-2222-3333-4444-555555551370}"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"Position", L"Before"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"PositionCompare", L"{B2222222-3333-4444-5555-666666661371}"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"HasLUAShield", L""));
    CHECK(reg_write_dword(HKEY_CURRENT_USER, sub, L"CommandFlags", 0x20u));
    swprintf(sub, 256, L"%ls\\shell\\OpenVerb\\Shell\\ChildA", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"MUIVerb", L"Child Verb A"));
    swprintf(sub, 256, L"%ls\\shell\\Windows.separator", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"MUIVerb", L"Separator"));
    swprintf(sub, 256, L"%ls\\shell\\DisabledVerb", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"LegacyDisable", L""));
    swprintf(sub, 256, L"%ls\\shell\\SingleVerb", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"MultiSelectModel", L"Single"));

    HKEY hk_parent = NULL;
    CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, root, 0, G_KEY_READ, &hk_parent) == ERROR_SUCCESS);

    // Unaligned GUID + unaligned out pointer.
    BYTE unaligned[64];
    memset(unaligned, 0, sizeof(unaligned));
    memcpy(unaligned + 1, &k_iid_iexplorercommand, sizeof(GUID));
    CHECK(pGetRegDataDrivenCommand(
              NULL, hk_parent, L"OpenVerb",
              (const GUID *)(unaligned + 1),
              (void **)(unaligned + 19)) == G_S_OK);
    void *cmd = NULL;
    memcpy(&cmd, unaligned + 19, sizeof(void *));
    CHECK(cmd != NULL);

    // Close caller HKEY immediately to prove RegDataDrivenCommand owns a private duplicate.
    CHECK(pRegCloseKey(hk_parent) == ERROR_SUCCESS);
    hk_parent = NULL;

    // COM live identity across tearoff interfaces.
    {
        const GUID *ifaces[] = {
            &k_iid_iexplorercommand2,
            &k_iid_iregdatadrivencommand,
            &k_iid_iobjectwithsite,
            &k_iid_iobjectwithselection,
            &k_iid_iobjectwithassocelem,
            &k_iid_ihandlerinfo,
            &k_iid_ihandlerinfo2,
            &k_iid_iserviceprovider,
            &k_iid_iexplorercommandwithbg,
        };
        void *unk0 = NULL;
        CHECK(call_qi(cmd, &k_iid_iunknown, &unk0) == G_S_OK);
        CHECK(unk0 == cmd);
        for (size_t i = 0; i < sizeof(ifaces) / sizeof(ifaces[0]); i++) {
            void *p = NULL;
            void *u = NULL;
            CHECK(call_qi(cmd, ifaces[i], &p) == G_S_OK && p != NULL);
            CHECK(call_qi(p, &k_iid_iunknown, &u) == G_S_OK);
            CHECK(u == unk0);
            call_release(u);
            call_release(p);
        }
        call_release(unk0);
    }

    // Metadata getters on IExplorerCommand + IExplorerCommand2 + IRegDataDrivenCommand.
    {
        void *cmd2 = NULL;
        void *rdc = NULL;
        CHECK(call_qi(cmd, &k_iid_iexplorercommand2, &cmd2) == G_S_OK);
        CHECK(call_qi(cmd, &k_iid_iregdatadrivencommand, &rdc) == G_S_OK);

        LPWSTR ws = NULL;
        CHECK(((pfn_cmd_str)vtbl_of(cmd)[3])(cmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"Open Guest Verbs137") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_str)vtbl_of(cmd)[4])(cmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"shell32.dll,-42") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_str)vtbl_of(cmd)[5])(cmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"Guest Tooltip") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_str)vtbl_of(cmd2)[11])(cmd2, NULL, &ws) == G_S_OK && wcscmp(ws, L"Guest Extended Info") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_str)vtbl_of(cmd2)[12])(cmd2, NULL, &ws) == G_S_OK && wcscmp(ws, L"Guest Tip Title") == 0);
        pCoTaskMemFree(ws);

        // Guard-page bad psia on GetTitle -> E_POINTER.
        CHECK(((pfn_cmd_str)vtbl_of(cmd)[3])(cmd, boundary - 4, &ws) == G_E_POINTER);

        GUID got_g;
        memset(&got_g, 0, sizeof(got_g));
        CHECK(((pfn_cmd_guid)vtbl_of(cmd)[6])(cmd, &got_g) == G_S_OK);
        CHECK(guid_eq(&got_g, &k_canon_guid));

        DWORD flags = 0;
        CHECK(((pfn_cmd_flags)vtbl_of(cmd)[9])(cmd, &flags) == G_S_OK);
        CHECK(flags == (0x20u | G_ECF_HASSUBCOMMANDS | G_ECF_HASLUASHIELD));

        DWORD pos = 0;
        GUID pos_cmp;
        memset(&pos_cmp, 0, sizeof(pos_cmp));
        CHECK(((pfn_rdc_getpos)vtbl_of(rdc)[5])(rdc, &pos, &pos_cmp) == G_S_OK);
        CHECK(pos == G_CMDPOS_BEFORE && guid_eq(&pos_cmp, &k_pos_guid));

        HKEY got_hk = NULL;
        LPWSTR got_name = NULL;
        CHECK(((pfn_rdc_getkn)vtbl_of(rdc)[4])(rdc, &got_hk, &got_name) == G_S_OK);
        CHECK(got_hk != NULL && got_name != NULL && wcscmp(got_name, L"OpenVerb") == 0);
        pCoTaskMemFree(got_name);
        CHECK(pRegCloseKey(got_hk) == ERROR_SUCCESS);

        // Overlapping out-pointers on GetKeyAndName / GetPosition -> E_INVALIDARG.
        BYTE ov[32];
        CHECK(((pfn_rdc_getkn)vtbl_of(rdc)[4])(rdc, (HKEY *)ov, (LPWSTR *)(ov + 4)) == G_E_INVALIDARG);
        CHECK(((pfn_rdc_getpos)vtbl_of(rdc)[5])(rdc, (DWORD *)ov, (GUID *)(ov + 2)) == G_E_INVALIDARG);

        // EnumSubCommands -> Child Verb A.
        void *sub_enum = NULL;
        CHECK(((pfn_cmd_enum)vtbl_of(cmd)[10])(cmd, &sub_enum) == G_S_OK && sub_enum != NULL);
        void *sub_cmd = NULL;
        ULONG fetched = 0;
        CHECK(((pfn_enum_next)vtbl_of(sub_enum)[3])(sub_enum, 1, &sub_cmd, &fetched) == G_S_OK);
        CHECK(fetched == 1 && sub_cmd != NULL);
        CHECK(((pfn_cmd_str)vtbl_of(sub_cmd)[3])(sub_cmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"Child Verb A") == 0);
        pCoTaskMemFree(ws);
        call_release(sub_cmd);
        call_release(sub_enum);

        call_release(rdc);
        call_release(cmd2);
    }
    call_release(cmd);

    // Separator "|", LegacyDisable, MultiSelectModel="Single".
    CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, root, 0, G_KEY_READ, &hk_parent) == ERROR_SUCCESS);
    {
        void *sep = NULL;
        DWORD fl = 0;
        CHECK(pGetRegDataDrivenCommand(NULL, hk_parent, L"|", &k_iid_iexplorercommand, &sep) == G_S_OK);
        CHECK(((pfn_cmd_flags)vtbl_of(sep)[9])(sep, &fl) == G_S_OK && fl == G_ECF_ISSEPARATOR);
        call_release(sep);

        void *dis = NULL;
        DWORD st = 0;
        CHECK(pGetRegDataDrivenCommand(NULL, hk_parent, L"DisabledVerb", &k_iid_iexplorercommand, &dis) == G_S_OK);
        CHECK(((pfn_cmd_state)vtbl_of(dis)[7])(dis, NULL, TRUE, &st) == G_S_OK && st == G_ECS_HIDDEN);
        call_release(dis);

        void *sgl = NULL;
        guest_item_array arr2 = {g_gia_vtbl, 1, 2};
        CHECK(pGetRegDataDrivenCommand(NULL, hk_parent, L"SingleVerb", &k_iid_iexplorercommand, &sgl) == G_S_OK);
        CHECK(((pfn_cmd_state)vtbl_of(sgl)[7])(sgl, &arr2, TRUE, &st) == G_S_OK && st == G_ECS_HIDDEN);
        arr2.count = 1;
        CHECK(((pfn_cmd_state)vtbl_of(sgl)[7])(sgl, &arr2, TRUE, &st) == G_S_OK && st == G_ECS_ENABLED);
        CHECK(arr2.refs == 1);
        call_release(sgl);
    }

    // -----------------------------------------------------------------------
    // 3. GetRegDataDrivenCommandWithAssociation + IHandlerInfo/IHandlerInfo2
    // -----------------------------------------------------------------------
    {
        guest_assoc_elem ae = {g_gae_vtbl, 1};
        void *acmd = NULL;
        CHECK(pGetRegDataDrivenCommandWithAssociation(
                  NULL, &ae, NULL, L"AssocOnly", &k_iid_iexplorercommand, &acmd) == G_S_OK);
        LPWSTR ws = NULL;
        CHECK(((pfn_cmd_str)vtbl_of(acmd)[3])(acmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"GuestAssocVerbTitle") == 0);
        pCoTaskMemFree(ws);
        GUID got_g;
        CHECK(((pfn_cmd_guid)vtbl_of(acmd)[6])(acmd, &got_g) == G_S_OK && guid_eq(&got_g, &k_ae_canon_guid));

        void *sp = NULL;
        void *hi2 = NULL;
        CHECK(call_qi(acmd, &k_iid_iserviceprovider, &sp) == G_S_OK);
        CHECK(((pfn_sp_qs)vtbl_of(sp)[3])(sp, &k_iid_ihandlerinfo, &k_iid_ihandlerinfo2, &hi2) == G_S_OK);
        CHECK(((pfn_hi_str)vtbl_of(hi2)[3])(hi2, &ws) == G_S_OK && wcscmp(ws, L"GuestApp137") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_hi_str)vtbl_of(hi2)[4])(hi2, &ws) == G_S_OK && wcscmp(ws, L"GuestPublisher137") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_hi_str)vtbl_of(hi2)[5])(hi2, &ws) == G_S_OK && wcscmp(ws, L"guest.dll,-7") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_hi_str)vtbl_of(hi2)[6])(hi2, &ws) == G_S_OK && wcscmp(ws, L"Guest.Verbs137.App") == 0);
        pCoTaskMemFree(ws);
        call_release(hi2);
        call_release(sp);

        void *owae = NULL;
        void *got_ae = NULL;
        CHECK(call_qi(acmd, &k_iid_iobjectwithassocelem, &owae) == G_S_OK);
        CHECK(((pfn_ows_get)vtbl_of(owae)[4])(owae, &k_iid_iassocelem, &got_ae) == G_S_OK);
        CHECK(got_ae == &ae);
        call_release(got_ae);
        call_release(owae);
        call_release(acmd);
        CHECK(ae.refs == 1);
    }

    // -----------------------------------------------------------------------
    // 4. Real guest COM activation: ExplorerCommandHandler (reentry),
    //    DelegateExecute (IExecuteCommand), CommandStateHandler (E_PENDING vs slow),
    //    and IHandlerActivationHost denial.
    // -----------------------------------------------------------------------
    guest_delegate gd = {g_gd_cmd_vtbl, g_gd_init_vtbl, g_gd_exec_vtbl, 1, 0, 0, 0, 0, 0, NULL};
    guest_factory gd_fac = {g_gf_vtbl, 1, &gd};
    DWORD gd_cookie = 0;
    CHECK(pCoRegisterClassObject(&k_clsid_delegate, &gd_fac, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &gd_cookie) == G_S_OK);

    guest_state_handler gsh = {g_gsh_vtbl, 1, 0};
    guest_factory gsh_fac = {g_gf_vtbl, 1, &gsh};
    DWORD gsh_cookie = 0;
    CHECK(pCoRegisterClassObject(&k_clsid_state, &gsh_fac, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &gsh_cookie) == G_S_OK);

    swprintf(sub, 256, L"%ls\\shell\\DelVerb", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"ExplorerCommandHandler", L"{D4444444-5555-6666-7777-888888881373}"));
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"Icon", L"guest-fallback.ico"));
    swprintf(sub, 256, L"%ls\\shell\\ExecVerb\\command", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"DelegateExecute", L"{D4444444-5555-6666-7777-888888881373}"));
    swprintf(sub, 256, L"%ls\\shell\\StateVerb", root);
    CHECK(reg_write_sz(HKEY_CURRENT_USER, sub, L"CommandStateHandler", L"{D5555555-6666-7777-8888-999999991374}"));

    {
        void *del_cmd = NULL;
        CHECK(pGetRegDataDrivenCommand(NULL, hk_parent, L"DelVerb", &k_iid_iexplorercommand, &del_cmd) == G_S_OK);
        CHECK(gd.init_calls == 1);
        LPWSTR ws = NULL;
        CHECK(((pfn_cmd_str)vtbl_of(del_cmd)[3])(del_cmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"GuestDelegateTitle137") == 0);
        pCoTaskMemFree(ws);
        // Delegate returns E_NOTIMPL for GetIcon -> falls back to registry Icon value.
        CHECK(((pfn_cmd_str)vtbl_of(del_cmd)[4])(del_cmd, NULL, &ws) == G_S_OK && wcscmp(ws, L"guest-fallback.ico") == 0);
        pCoTaskMemFree(ws);
        // Callback reentry: Invoke calls del_cmd->GetFlags while inside delegate->Invoke.
        gd.reenter_target = del_cmd;
        CHECK(((pfn_cmd_invoke)vtbl_of(del_cmd)[8])(del_cmd, NULL, NULL) == G_S_OK);
        CHECK(gd.invoke_calls == 1 && gd.reentered_flags == 0x40u);
        gd.reenter_target = NULL;
        call_release(del_cmd);

        void *exec_cmd = NULL;
        CHECK(pGetRegDataDrivenCommand(NULL, hk_parent, L"ExecVerb", &k_iid_iexplorercommand, &exec_cmd) == G_S_OK);
        CHECK(((pfn_cmd_invoke)vtbl_of(exec_cmd)[8])(exec_cmd, NULL, NULL) == G_S_OK);
        CHECK(gd.exec_calls == 1 && gd.show_cmd_seen == 1);
        call_release(exec_cmd);

        void *st_cmd = NULL;
        DWORD st = 0xFFFFu;
        CHECK(pGetRegDataDrivenCommand(NULL, hk_parent, L"StateVerb", &k_iid_iexplorercommand, &st_cmd) == G_S_OK);
        CHECK(((pfn_cmd_state)vtbl_of(st_cmd)[7])(st_cmd, NULL, FALSE, &st) == G_E_PENDING);
        CHECK(st == G_ECS_DISABLED && gsh.calls == 0);
        CHECK(((pfn_cmd_state)vtbl_of(st_cmd)[7])(st_cmd, NULL, TRUE, &st) == G_S_OK);
        CHECK(st == 0x08u && gsh.calls == 1);

        // Attach IHandlerActivationHost denying site -> E_ACCESSDENIED.
        guest_deny_site deny = {g_gds_sp_vtbl, g_gds_host_vtbl, 1, 0};
        void *ows = NULL;
        CHECK(call_qi(st_cmd, &k_iid_iobjectwithsite, &ows) == G_S_OK);
        CHECK(((pfn_ows_set)vtbl_of(ows)[3])(ows, &deny) == G_S_OK);
        call_release(ows);
        CHECK(((pfn_cmd_state)vtbl_of(st_cmd)[7])(st_cmd, NULL, TRUE, &st) == G_E_ACCESSDENIED);
        CHECK(deny.before_calls == 1 && gsh.calls == 1);
        call_release(st_cmd);
        CHECK(deny.refs == 1);
    }

    CHECK(pRegCloseKey(hk_parent) == ERROR_SUCCESS);
    hk_parent = NULL;

    // -----------------------------------------------------------------------
    // 5. GetCommandProviderForFolderType: parent inheritance, CommandStore,
    //    site selection switch (TasksNoItemsSelected vs TasksItemsSelected),
    //    CFolderTypeCommand (0 + Unordered + Invoke), IObjectWithRegistryKey.
    // -----------------------------------------------------------------------
    const wchar_t *ft_child_key =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{E1111111-1111-2222-3333-444444441375}";
    const wchar_t *ft_parent_key =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{E2222222-1111-2222-3333-444444441376}";
    const wchar_t *cs_verb_key =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CommandStore\\shell\\GuestVerbs137Canon";

    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, ft_child_key);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, ft_parent_key);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, cs_verb_key);

    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, ft_child_key, L"Parent", L"{E2222222-1111-2222-3333-444444441376}"));
    swprintf(sub, 256, L"%ls\\TasksNoItemsSelected", ft_parent_key);
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, sub, NULL, L"GuestVerbs137Canon"));
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, cs_verb_key, L"MUIVerb", L"Guest Store Command"));

    swprintf(sub, 256, L"%ls\\TasksItemsSelected\\0\\{E3333333-1111-2222-3333-444444441377}", ft_child_key);
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, sub, L"Title", L"Task Zero Title"));
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, sub, L"Icon", L"task0.ico"));
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, sub, L"InfoTip", L"Task Zero Tip"));
    swprintf(sub, 256, L"%ls\\TasksItemsSelected\\0\\{E3333333-1111-2222-3333-444444441377}\\command", ft_child_key);
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, sub, L"DelegateExecute", L"{D4444444-5555-6666-7777-888888881373}"));

    swprintf(sub, 256, L"%ls\\TasksItemsSelected\\Unordered\\{E4444444-1111-2222-3333-444444441378}", ft_child_key);
    CHECK(reg_write_sz(HKEY_LOCAL_MACHINE, sub, L"Title", L"Unordered Task Title"));

    {
        void *prov = NULL;
        CHECK(pGetCommandProviderForFolderType(&k_ft_child, &prov) == G_S_OK && prov != NULL);

        // Verify COM identity on IExplorerCommandProvider.
        {
            void *prov2 = NULL;
            void *u = NULL;
            CHECK(call_qi(prov, &k_iid_iexplorercommandprovider, &prov2) == G_S_OK && prov2 == prov);
            CHECK(call_qi(prov2, &k_iid_iunknown, &u) == G_S_OK && u == prov);
            call_release(u);
            call_release(prov2);
        }

        // GetCommand always zeroes *ppv and returns E_NOTIMPL.
        void *dummy = (void *)(uintptr_t)0x9999u;
        CHECK(((pfn_prov_getcmd)vtbl_of(prov)[4])(prov, &k_ft_task0, &k_iid_iexplorercommand, &dummy) == G_E_NOTIMPL);
        CHECK(dummy == NULL);

        // Guard-page site & riid on GetCommands -> E_POINTER.
        CHECK(((pfn_prov_getcmds)vtbl_of(prov)[3])(prov, boundary - 4, &k_iid_ienumexplorercommand, &dummy) == G_E_POINTER);
        CHECK(((pfn_prov_getcmds)vtbl_of(prov)[3])(prov, NULL, (const GUID *)(boundary - 8), &dummy) == G_E_POINTER);

        // NULL site -> selection state 2 -> parent TasksNoItemsSelected -> CommandStore.
        void *en = NULL;
        CHECK(((pfn_prov_getcmds)vtbl_of(prov)[3])(prov, NULL, &k_iid_ienumexplorercommand, &en) == G_S_OK && en != NULL);

        // Verify COM identity between IEnumExplorerCommand and IObjectWithRegistryKey.
        void *owrk = NULL;
        void *u1 = NULL;
        void *u2 = NULL;
        CHECK(call_qi(en, &k_iid_iobjectwithregkey, &owrk) == G_S_OK);
        CHECK(call_qi(en, &k_iid_iunknown, &u1) == G_S_OK);
        CHECK(call_qi(owrk, &k_iid_iunknown, &u2) == G_S_OK);
        CHECK(u1 == u2);
        call_release(u1);
        call_release(u2);
        // IObjectWithRegistryKey::GetKey -> E_NOTIMPL; SetKey(NULL) -> error.
        HKEY dummy_hk = (HKEY)(uintptr_t)0x1234u;
        CHECK(((pfn_regkey_get)vtbl_of(owrk)[4])(owrk, G_KEY_READ, &dummy_hk) == G_E_NOTIMPL);
        CHECK(dummy_hk == NULL);
        CHECK(((pfn_regkey_set)vtbl_of(owrk)[3])(owrk, NULL) < 0);
        call_release(owrk);

        void *c = NULL;
        ULONG fetched = 0;
        LPWSTR ws = NULL;
        CHECK(((pfn_enum_next)vtbl_of(en)[3])(en, 1, &c, &fetched) == G_S_OK && fetched == 1 && c != NULL);
        CHECK(((pfn_cmd_str)vtbl_of(c)[3])(c, NULL, &ws) == G_S_OK && wcscmp(ws, L"Guest Store Command") == 0);
        pCoTaskMemFree(ws);
        call_release(c);

        // Exhausted -> S_FALSE, Skip/Clone -> E_NOTIMPL, Reset -> S_OK, overlapping Next -> E_INVALIDARG.
        CHECK(((pfn_enum_next)vtbl_of(en)[3])(en, 1, &c, &fetched) == G_S_FALSE && fetched == 0);
        CHECK(((pfn_enum_skip)vtbl_of(en)[4])(en, 1) == G_E_NOTIMPL);
        void *cloned = (void *)(uintptr_t)0x1111u;
        CHECK(((pfn_enum_clone)vtbl_of(en)[6])(en, &cloned) == G_E_NOTIMPL && cloned == NULL);
        CHECK(((pfn_enum_reset)vtbl_of(en)[5])(en) == G_S_OK);
        BYTE ov[16];
        CHECK(((pfn_enum_next)vtbl_of(en)[3])(en, 1, (void **)ov, (ULONG *)(ov + 4)) == G_E_INVALIDARG);
        call_release(en);

        // Site with 1 selected item -> child TasksItemsSelected (bucket "0" + "Unordered").
        guest_item_array sel1 = {g_gia_vtbl, 1, 1};
        guest_view_site vsite = {g_gvs_sp_vtbl, g_gvs_fv_vtbl, 1, &sel1};
        CHECK(((pfn_prov_getcmds)vtbl_of(prov)[3])(prov, &vsite, &k_iid_ienumexplorercommand, &en) == G_S_OK);

        void *cmds[2] = {NULL, NULL};
        CHECK(((pfn_enum_next)vtbl_of(en)[3])(en, 2, cmds, &fetched) == G_S_OK && fetched == 2);
        CHECK(((pfn_cmd_str)vtbl_of(cmds[0])[3])(cmds[0], NULL, &ws) == G_S_OK && wcscmp(ws, L"Task Zero Title") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_str)vtbl_of(cmds[0])[4])(cmds[0], NULL, &ws) == G_S_OK && wcscmp(ws, L"task0.ico") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_str)vtbl_of(cmds[0])[5])(cmds[0], NULL, &ws) == G_S_OK && wcscmp(ws, L"Task Zero Tip") == 0);
        pCoTaskMemFree(ws);
        GUID g0;
        CHECK(((pfn_cmd_guid)vtbl_of(cmds[0])[6])(cmds[0], &g0) == G_S_OK && guid_eq(&g0, &k_ft_task0));
        DWORD st0 = 99u, fl0 = 99u;
        CHECK(((pfn_cmd_state)vtbl_of(cmds[0])[7])(cmds[0], NULL, FALSE, &st0) == G_S_OK && st0 == G_ECS_ENABLED);
        CHECK(((pfn_cmd_flags)vtbl_of(cmds[0])[9])(cmds[0], &fl0) == G_S_OK && fl0 == G_ECF_DEFAULT);
        void *sub0 = (void *)(uintptr_t)0x1u;
        CHECK(((pfn_cmd_enum)vtbl_of(cmds[0])[10])(cmds[0], &sub0) == G_E_NOTIMPL && sub0 == NULL);
        // Invoke CFolderTypeCommand via DelegateExecute -> increments gd.exec_calls to 2.
        CHECK(((pfn_cmd_invoke)vtbl_of(cmds[0])[8])(cmds[0], NULL, NULL) == G_S_OK);
        CHECK(gd.exec_calls == 2);

        GUID g1;
        CHECK(((pfn_cmd_str)vtbl_of(cmds[1])[3])(cmds[1], NULL, &ws) == G_S_OK && wcscmp(ws, L"Unordered Task Title") == 0);
        pCoTaskMemFree(ws);
        CHECK(((pfn_cmd_guid)vtbl_of(cmds[1])[6])(cmds[1], &g1) == G_S_OK && guid_eq(&g1, &k_ft_task_u));

        call_release(cmds[0]);
        call_release(cmds[1]);
        call_release(en);
        call_release(prov);
        CHECK(vsite.refs == 1 && sel1.refs == 1);
    }

    CHECK(pCoRevokeClassObject(gd_cookie) == G_S_OK);
    CHECK(pCoRevokeClassObject(gsh_cookie) == G_S_OK);
    CHECK(gd.refs == 1 && gd_fac.refs == 1);
    CHECK(gsh.refs == 1 && gsh_fac.refs == 1);

    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, ft_child_key);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, ft_parent_key);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, cs_verb_key);
    pRegDeleteTreeW(HKEY_CURRENT_USER, root);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != 0);
    pCoUninitialize();

    puts("PASS zero_verbs137");
    return 0;
}
