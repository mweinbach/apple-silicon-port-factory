// Dynamic Win64 guest test for verified guest-local combase.dll COM aggregated
// identity and identity handler exports replacing Wine 12 stubs in
// db/wine12_exports.tsv:
//   - InternalCreateCAggId         (Win10 #397 0xcdf30; Win11 22621 #487 0x1deea0; 26100 #488 0x1afa20)
//   - InternalCreateIdentityHandler (Win10 #398 0x169c00; Win11 22621 #488 0x1df7e0; 26100 #489 0x1b01f0)
//
// Exercises:
//   - Parameter validation, unaligned stack buffers, and read-only page guards
//   - CAggId controlling outer identity (IUnknown, IMultiQI, IAggregatedIdentity,
//     IStdIdentity delegation, IAggregatedIdentity::SetHandler once-only binding,
//     custom interface & IMultiQI delegation, lazy CreateHandler via
//     CoRegisterClassObject(CLSCTX_INPROC_HANDLER), unregistered REGDB_E_CLASSNOTREG)
//   - CStdIdentity standalone (all 11 interfaces, canonical identity, IProxyManager
//     0x401 behavior, IMarshal/IMarshal2 local standard OBJREF UnmarshalInterface
//     and ReleaseMarshalData, IMultiQI, disconnected IClientSecurity / IRpcOptions /
//     ICallFactory / IForegroundTransfer / IProxyServerIdentity)
//   - CStdIdentity aggregated (ole32!CreateRemoteHandler pattern: non-delegating
//     IUnknown & IInternalUnknown::QueryInternalInterface, outer delegation)
//   - Cross-thread STA / MTA apartment affinity (RPC_E_WRONG_THREAD)
//   - ProcessView HeapFree hardening
//   - Stale handler / stale outer refusal, re-entrant COM callbacks, and
//     mid-callback output revocation regressions
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_S_OK                     ((HRESULT)0x00000000L)
#define G_S_FALSE                  ((HRESULT)0x00000001L)
#define G_E_NOTIMPL                ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE            ((HRESULT)0x80004002L)
#define G_E_POINTER                ((HRESULT)0x80004003L)
#define G_E_FAIL                   ((HRESULT)0x80004005L)
#define G_CO_E_NOT_SUPPORTED       ((HRESULT)0x80004021L)
#define G_E_INVALIDARG             ((HRESULT)0x80070057L)
#define G_REGDB_E_CLASSNOTREG      ((HRESULT)0x80040154L)
#define G_CO_E_OBJNOTCONNECTED     ((HRESULT)0x800401FDL)
#define G_RPC_E_WRONG_THREAD       ((HRESULT)0x8001010EL)

#define G_COINIT_MTA               0x0u
#define G_COINIT_STA               0x2u
#define G_CLSCTX_INPROC_HANDLER    0x2u
#define G_REGCLS_MULTIPLEUSE       0x1u
#define G_MSHCTX_INPROC            0x3u

typedef HRESULT (WINAPI *fn_InternalCreateCAggId)(const GUID *, void **);
typedef HRESULT (WINAPI *fn_InternalCreateIdentityHandler)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef HRESULT (WINAPI *fn_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef HRESULT (WINAPI *fn_CoMarshalInterface)(void *, const GUID *, void *, DWORD, void *, DWORD);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);

typedef struct G_MULTI_QI {
    const GUID *pIID;
    void       *pItf;
    HRESULT     hr;
} G_MULTI_QI;

typedef struct IUnknownVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
} IUnknownVtbl;

typedef struct IAggIdVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *QueryMultipleInterfaces)(void *, ULONG, G_MULTI_QI *);
    HRESULT (WINAPI *SetHandler)(void *, void *);
} IAggIdVtbl;

typedef struct IMultiQIVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *QueryMultipleInterfaces)(void *, ULONG, G_MULTI_QI *);
} IMultiQIVtbl;

typedef struct IInternalUnknownVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *QueryInternalInterface)(void *, const GUID *, void **);
} IInternalUnknownVtbl;

typedef struct IProxyManagerVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *CreateServer)(void *, const GUID *, DWORD, void *);
    BOOL    (WINAPI *IsConnected)(void *);
    HRESULT (WINAPI *LockConnection)(void *, BOOL, BOOL);
    void    (WINAPI *Disconnect)(void *);
    HRESULT (WINAPI *GetConnectionStatus)(void *);
} IProxyManagerVtbl;

typedef struct IMarshalVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetUnmarshalClass)(void *, const GUID *, void *, DWORD, void *, DWORD, GUID *);
    HRESULT (WINAPI *GetMarshalSizeMax)(void *, const GUID *, void *, DWORD, void *, DWORD, DWORD *);
    HRESULT (WINAPI *MarshalInterface)(void *, void *, const GUID *, void *, DWORD, void *, DWORD);
    HRESULT (WINAPI *UnmarshalInterface)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *ReleaseMarshalData)(void *, void *);
    HRESULT (WINAPI *DisconnectObject)(void *, DWORD);
} IMarshalVtbl;

typedef struct IClientSecurityVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *QueryBlanket)(void *, void *, DWORD *, DWORD *, WCHAR **, DWORD *, DWORD *, void **, DWORD *);
    HRESULT (WINAPI *SetBlanket)(void *, void *, DWORD, DWORD, const WCHAR *, DWORD, DWORD, void *, DWORD);
    HRESULT (WINAPI *CopyProxy)(void *, void *, void **);
} IClientSecurityVtbl;

typedef struct IRpcOptionsVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *Set)(void *, void *, DWORD, ULONG_PTR);
    HRESULT (WINAPI *Query)(void *, void *, DWORD, ULONG_PTR *);
} IRpcOptionsVtbl;

typedef struct ICallFactoryVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *CreateCall)(void *, const GUID *, void *, const GUID *, void **);
} ICallFactoryVtbl;

typedef struct IForegroundTransferVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *AllowForegroundTransfer)(void *, void *);
} IForegroundTransferVtbl;

typedef struct IProxyServerIdentityVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetServerProcessId)(void *, DWORD *);
    HRESULT (WINAPI *GetServerProcessHandle)(void *, DWORD, BOOL, HANDLE *);
} IProxyServerIdentityVtbl;

typedef struct IStreamVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *Read)(void *, void *, ULONG, ULONG *);
    HRESULT (WINAPI *Write)(void *, const void *, ULONG, ULONG *);
    HRESULT (WINAPI *Seek)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *);
} IStreamVtbl;

typedef struct IClassFactoryVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *CreateInstance)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} IClassFactoryVtbl;

// Standard & retail IIDs/CLSIDs
static const GUID G_IID_IUnknown             = { 0x00000000, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IClassFactory        = { 0x00000001, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IMarshal             = { 0x00000003, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IProxyManager        = { 0x00000008, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IStdIdentity         = { 0x0000001b, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IMultiQI             = { 0x00000020, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IInternalUnknown     = { 0x00000021, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IAggregatedIdentity  = { 0x00000039, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IClientSecurity      = { 0x0000013d, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IServerSecurity      = { 0x0000013e, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IRpcOptions          = { 0x00000144, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IForegroundTransfer  = { 0x00000145, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_IMarshal2            = { 0x000001cf, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID G_IID_ICallFactory         = { 0x1c733a30, 0x2a1c, 0x11ce, { 0xad,0xe5,0x00,0xaa,0x00,0x44,0x77,0x3d } };
static const GUID G_IID_IProxyServerIdentity = { 0x5524fe34, 0x8da7, 0x40a8, { 0x81,0x65,0xe8,0xb3,0x7a,0x8b,0x4a,0x4b } };
static const GUID G_IID_IAgileObject         = { 0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0,0xff,0xee,0x64,0xca,0x8f,0x5b,0x90 } };
static const GUID G_IID_INoMarshal           = { 0xecc8691b, 0xc1db, 0x4dc0, { 0x85,0x5e,0x65,0xf6,0xc5,0x51,0xaf,0x49 } };
static const GUID G_CLSID_StdMarshal         = { 0x00000017, 0x0000, 0x0000, { 0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46 } };

// Test GUIDs
static const GUID G_IID_Custom   = { 0x47710001, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x01 } };
static const GUID G_IID_Missing  = { 0x47710002, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x02 } };
static const GUID G_CLSID_Bound  = { 0x47710010, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x10 } };
static const GUID G_CLSID_Lazy   = { 0x47710011, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x11 } };
static const GUID G_CLSID_Unreg  = { 0x47710012, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x12 } };
static const GUID G_CLSID_Race   = { 0x47710013, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x13 } };
static const GUID G_CLSID_Drop   = { 0x47710014, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x14 } };
static const GUID G_CLSID_Revoke = { 0x47710015, 0x4771, 0x4771, { 0xa7,0x71,0x00,0x00,0x00,0x00,0x00,0x15 } };

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

// ============================================================================
// Guest COM object 1: Outer aggregator / simple local marshal target
// ============================================================================

typedef struct GuestOuter {
    const IUnknownVtbl *vtbl;
    LONG refs;
    LONG qi_calls;
    LONG add_calls;
    LONG rel_calls;
} GuestOuter;

static ULONG WINAPI outer_add_ref(void *iface) {
    GuestOuter *self = (GuestOuter *)iface;
    InterlockedIncrement(&self->add_calls);
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI outer_release(void *iface) {
    GuestOuter *self = (GuestOuter *)iface;
    InterlockedIncrement(&self->rel_calls);
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI outer_qi(void *iface, const GUID *riid, void **out) {
    GuestOuter *self = (GuestOuter *)iface;
    InterlockedIncrement(&self->qi_calls);
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_Custom)) {
        outer_add_ref(iface);
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static const IUnknownVtbl g_outer_vtbl = {
    outer_qi,
    outer_add_ref,
    outer_release,
};

// ============================================================================
// Guest COM object 2: Aggregatable inner handler (IUnknown + IMultiQI + Custom)
// ============================================================================

typedef struct GuestHandler {
    const IUnknownVtbl *unk_vtbl;
    const IMultiQIVtbl *mqi_vtbl;
    const IUnknownVtbl *custom_vtbl;
    void *outer;
    LONG refs;
    LONG mqi_calls;
    LONG destroyed;
} GuestHandler;

static HRESULT WINAPI gh_inner_qi(void *iface, const GUID *riid, void **out) {
    GuestHandler *self = (GuestHandler *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&self->refs);
        *out = &self->unk_vtbl;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_IMultiQI)) {
        InterlockedIncrement(&self->refs);
        *out = &self->mqi_vtbl;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_Custom)) {
        if (self->outer) {
            (*(const IUnknownVtbl *const *)self->outer)->AddRef(self->outer);
        } else {
            InterlockedIncrement(&self->refs);
        }
        *out = &self->custom_vtbl;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gh_inner_add_ref(void *iface) {
    GuestHandler *self = (GuestHandler *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gh_inner_release(void *iface) {
    GuestHandler *self = (GuestHandler *)iface;
    LONG rem = InterlockedDecrement(&self->refs);
    if (rem == 0) {
        InterlockedIncrement(&self->destroyed);
    }
    return (ULONG)rem;
}

static GuestHandler *gh_from_mqi(void *iface) {
    return (GuestHandler *)((char *)iface - offsetof(GuestHandler, mqi_vtbl));
}

static GuestHandler *gh_from_custom(void *iface) {
    return (GuestHandler *)((char *)iface - offsetof(GuestHandler, custom_vtbl));
}

static HRESULT WINAPI gh_mqi_qi(void *iface, const GUID *riid, void **out) {
    return gh_inner_qi(gh_from_mqi(iface), riid, out);
}

static ULONG WINAPI gh_mqi_add_ref(void *iface) {
    return gh_inner_add_ref(gh_from_mqi(iface));
}

static ULONG WINAPI gh_mqi_release(void *iface) {
    return gh_inner_release(gh_from_mqi(iface));
}

static HRESULT WINAPI gh_mqi_query(void *iface, ULONG count, G_MULTI_QI *mqis) {
    GuestHandler *self = gh_from_mqi(iface);
    InterlockedIncrement(&self->mqi_calls);
    ULONG ok = 0;
    for (ULONG i = 0; i < count; ++i) {
        if (mqis[i].pItf != NULL) {
            ok++;
            continue;
        }
        void *p = NULL;
        HRESULT hr = gh_inner_qi(self, mqis[i].pIID, &p);
        mqis[i].pItf = p;
        mqis[i].hr = hr;
        if (hr >= 0) ok++;
    }
    if (ok == count) return G_S_OK;
    return ok > 0 ? G_S_FALSE : G_E_NOINTERFACE;
}

static HRESULT WINAPI gh_custom_qi(void *iface, const GUID *riid, void **out) {
    GuestHandler *self = gh_from_custom(iface);
    if (self->outer) {
        return (*(const IUnknownVtbl *const *)self->outer)->QueryInterface(self->outer, riid, out);
    }
    return gh_inner_qi(self, riid, out);
}

static ULONG WINAPI gh_custom_add_ref(void *iface) {
    GuestHandler *self = gh_from_custom(iface);
    if (self->outer) {
        return (*(const IUnknownVtbl *const *)self->outer)->AddRef(self->outer);
    }
    return gh_inner_add_ref(self);
}

static ULONG WINAPI gh_custom_release(void *iface) {
    GuestHandler *self = gh_from_custom(iface);
    if (self->outer) {
        return (*(const IUnknownVtbl *const *)self->outer)->Release(self->outer);
    }
    return gh_inner_release(self);
}

static const IUnknownVtbl g_gh_unk_vtbl = { gh_inner_qi, gh_inner_add_ref, gh_inner_release };
static const IMultiQIVtbl g_gh_mqi_vtbl = { gh_mqi_qi, gh_mqi_add_ref, gh_mqi_release, gh_mqi_query };
static const IUnknownVtbl g_gh_custom_vtbl = { gh_custom_qi, gh_custom_add_ref, gh_custom_release };

static void gh_init(GuestHandler *h, void *outer) {
    memset(h, 0, sizeof(*h));
    h->unk_vtbl = &g_gh_unk_vtbl;
    h->mqi_vtbl = &g_gh_mqi_vtbl;
    h->custom_vtbl = &g_gh_custom_vtbl;
    h->outer = outer;
    h->refs = 1;
}

// ============================================================================
// Guest COM object 3: IClassFactory for lazy CAggId::CreateHandler
// ============================================================================

typedef struct LazyFactory {
    const IClassFactoryVtbl *vtbl;
    LONG refs;
    LONG create_calls;
    void *seen_outer;
    GuestHandler *target_handler;
} LazyFactory;

static HRESULT WINAPI lf_qi(void *iface, const GUID *riid, void **out) {
    LazyFactory *self = (LazyFactory *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IClassFactory)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI lf_add_ref(void *iface) {
    LazyFactory *self = (LazyFactory *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI lf_release(void *iface) {
    LazyFactory *self = (LazyFactory *)iface;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI lf_create_instance(void *iface, void *outer, const GUID *riid, void **out) {
    LazyFactory *self = (LazyFactory *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (outer && !guid_eq(riid, &G_IID_IUnknown)) return G_E_NOINTERFACE;
    InterlockedIncrement(&self->create_calls);
    self->seen_outer = outer;
    gh_init(self->target_handler, outer);
    *out = self->target_handler;
    return G_S_OK;
}

static HRESULT WINAPI lf_lock_server(void *iface, BOOL fLock) {
    (void)iface;
    (void)fLock;
    return G_S_OK;
}

static const IClassFactoryVtbl g_lf_vtbl = {
    lf_qi,
    lf_add_ref,
    lf_release,
    lf_create_instance,
    lf_lock_server,
};

// ============================================================================
// Guest COM object 4: Stale/re-entrant/revoking regression fixtures
// ============================================================================

typedef struct BadVtblObj {
    const void *vtbl;
} BadVtblObj;

typedef struct BadMqiHandler {
    const IUnknownVtbl *unk_vtbl;
    void *bad_mqi;
    LONG refs;
    LONG destroyed;
} BadMqiHandler;

static HRESULT WINAPI bmh_qi(void *iface, const GUID *riid, void **out) {
    BadMqiHandler *self = (BadMqiHandler *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_IMultiQI)) {
        *out = self->bad_mqi;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI bmh_add_ref(void *iface) {
    BadMqiHandler *self = (BadMqiHandler *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI bmh_release(void *iface) {
    BadMqiHandler *self = (BadMqiHandler *)iface;
    LONG rem = InterlockedDecrement(&self->refs);
    if (rem == 0) {
        InterlockedIncrement(&self->destroyed);
    }
    return (ULONG)rem;
}

static const IUnknownVtbl g_bmh_vtbl = { bmh_qi, bmh_add_ref, bmh_release };

typedef struct CallbackHandler {
    const IUnknownVtbl *unk_vtbl;
    const IMultiQIVtbl *mqi_vtbl;
    const IUnknownVtbl *custom_vtbl;
    void *outer;
    LONG refs;
    LONG destroyed;
    LONG qi_after_destroy;
    LONG destroyed_during_cb;
    int on_addref_reenter_set;
    void *reenter_loser;
    HRESULT reenter_set_hr;
    HRESULT reenter_qi_hr;
    void *reenter_qi_out;
    int on_qi_missing_release_outer;
    int on_qi_mqi_release_outer;
    int on_release_zero_probe_outer;
    HRESULT rel_qi_hr;
    void *rel_qi_out;
    ULONG rel_addref;
    ULONG rel_release;
    void *revoke_page_on_qi_mqi;
} CallbackHandler;

static HRESULT WINAPI cbh_inner_qi(void *iface, const GUID *riid, void **out) {
    CallbackHandler *self = (CallbackHandler *)iface;
    if (self->destroyed != 0) {
        InterlockedIncrement(&self->qi_after_destroy);
    }
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&self->refs);
        *out = &self->unk_vtbl;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_IMultiQI)) {
        if (self->on_qi_mqi_release_outer && self->outer) {
            self->on_qi_mqi_release_outer = 0;
            (*(const IUnknownVtbl *const *)self->outer)->Release(self->outer);
            self->destroyed_during_cb = self->destroyed;
            return G_E_NOINTERFACE;
        }
        if (self->revoke_page_on_qi_mqi) {
            DWORD oldp = 0;
            VirtualProtect(self->revoke_page_on_qi_mqi, 4096, PAGE_READONLY, &oldp);
            self->revoke_page_on_qi_mqi = NULL;
        }
        InterlockedIncrement(&self->refs);
        *out = &self->mqi_vtbl;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_Custom)) {
        if (self->outer) {
            (*(const IUnknownVtbl *const *)self->outer)->AddRef(self->outer);
        } else {
            InterlockedIncrement(&self->refs);
        }
        *out = &self->custom_vtbl;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_Missing) && self->on_qi_missing_release_outer && self->outer) {
        self->on_qi_missing_release_outer = 0;
        (*(const IUnknownVtbl *const *)self->outer)->Release(self->outer);
        self->destroyed_during_cb = self->destroyed;
        return G_E_NOINTERFACE;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI cbh_inner_add_ref(void *iface) {
    CallbackHandler *self = (CallbackHandler *)iface;
    ULONG r = (ULONG)InterlockedIncrement(&self->refs);
    if (self->on_addref_reenter_set && self->outer) {
        self->on_addref_reenter_set = 0;
        const IAggIdVtbl *avt = *(const IAggIdVtbl *const *)self->outer;
        self->reenter_set_hr = avt->SetHandler(self->outer, self->reenter_loser);
        void *u = NULL;
        self->reenter_qi_hr = avt->QueryInterface(self->outer, &G_IID_IUnknown, &u);
        self->reenter_qi_out = u;
        if (self->reenter_qi_hr == G_S_OK && u != NULL) {
            avt->Release(u);
        }
    }
    return r;
}

static ULONG WINAPI cbh_inner_release(void *iface) {
    CallbackHandler *self = (CallbackHandler *)iface;
    LONG rem = InterlockedDecrement(&self->refs);
    if (rem == 0) {
        InterlockedIncrement(&self->destroyed);
        if (self->on_release_zero_probe_outer && self->outer) {
            self->on_release_zero_probe_outer = 0;
            const IUnknownVtbl *ovt = *(const IUnknownVtbl *const *)self->outer;
            void *p = NULL;
            self->rel_qi_hr = ovt->QueryInterface(self->outer, &G_IID_IUnknown, &p);
            self->rel_qi_out = p;
            self->rel_addref = ovt->AddRef(self->outer);
            self->rel_release = ovt->Release(self->outer);
        }
    }
    return (ULONG)rem;
}

static CallbackHandler *cbh_from_mqi(void *iface) {
    return (CallbackHandler *)((char *)iface - offsetof(CallbackHandler, mqi_vtbl));
}

static CallbackHandler *cbh_from_custom(void *iface) {
    return (CallbackHandler *)((char *)iface - offsetof(CallbackHandler, custom_vtbl));
}

static HRESULT WINAPI cbh_mqi_qi(void *iface, const GUID *riid, void **out) {
    return cbh_inner_qi(cbh_from_mqi(iface), riid, out);
}

static ULONG WINAPI cbh_mqi_add_ref(void *iface) {
    return cbh_inner_add_ref(cbh_from_mqi(iface));
}

static ULONG WINAPI cbh_mqi_release(void *iface) {
    return cbh_inner_release(cbh_from_mqi(iface));
}

static HRESULT WINAPI cbh_mqi_query(void *iface, ULONG count, G_MULTI_QI *mqis) {
    CallbackHandler *self = cbh_from_mqi(iface);
    ULONG ok = 0;
    for (ULONG i = 0; i < count; ++i) {
        if (mqis[i].pItf != NULL) {
            ok++;
            continue;
        }
        void *p = NULL;
        HRESULT hr = cbh_inner_qi(self, mqis[i].pIID, &p);
        mqis[i].pItf = p;
        mqis[i].hr = hr;
        if (hr >= 0) ok++;
    }
    if (ok == count) return G_S_OK;
    return ok > 0 ? G_S_FALSE : G_E_NOINTERFACE;
}

static HRESULT WINAPI cbh_custom_qi(void *iface, const GUID *riid, void **out) {
    CallbackHandler *self = cbh_from_custom(iface);
    if (self->outer) {
        return (*(const IUnknownVtbl *const *)self->outer)->QueryInterface(self->outer, riid, out);
    }
    return cbh_inner_qi(self, riid, out);
}

static ULONG WINAPI cbh_custom_add_ref(void *iface) {
    CallbackHandler *self = cbh_from_custom(iface);
    if (self->outer) {
        return (*(const IUnknownVtbl *const *)self->outer)->AddRef(self->outer);
    }
    return cbh_inner_add_ref(self);
}

static ULONG WINAPI cbh_custom_release(void *iface) {
    CallbackHandler *self = cbh_from_custom(iface);
    if (self->outer) {
        return (*(const IUnknownVtbl *const *)self->outer)->Release(self->outer);
    }
    return cbh_inner_release(self);
}

static const IUnknownVtbl g_cbh_unk_vtbl = { cbh_inner_qi, cbh_inner_add_ref, cbh_inner_release };
static const IMultiQIVtbl g_cbh_mqi_vtbl = { cbh_mqi_qi, cbh_mqi_add_ref, cbh_mqi_release, cbh_mqi_query };
static const IUnknownVtbl g_cbh_custom_vtbl = { cbh_custom_qi, cbh_custom_add_ref, cbh_custom_release };

static void cbh_init(CallbackHandler *h, void *outer) {
    memset(h, 0, sizeof(*h));
    h->unk_vtbl = &g_cbh_unk_vtbl;
    h->mqi_vtbl = &g_cbh_mqi_vtbl;
    h->custom_vtbl = &g_cbh_custom_vtbl;
    h->outer = outer;
    h->refs = 1;
}

typedef struct CallbackFactory {
    const IClassFactoryVtbl *vtbl;
    LONG refs;
    CallbackHandler *primary;
    CallbackHandler *winner;
    int race_set_handler;
    HRESULT race_set_hr;
    int release_outer_in_create;
    void *revoke_page_in_create;
} CallbackFactory;

static HRESULT WINAPI cbf_qi(void *iface, const GUID *riid, void **out) {
    CallbackFactory *self = (CallbackFactory *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IClassFactory)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI cbf_add_ref(void *iface) {
    CallbackFactory *self = (CallbackFactory *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI cbf_release(void *iface) {
    CallbackFactory *self = (CallbackFactory *)iface;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI cbf_create_instance(void *iface, void *outer, const GUID *riid, void **out) {
    CallbackFactory *self = (CallbackFactory *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (outer && !guid_eq(riid, &G_IID_IUnknown)) return G_E_NOINTERFACE;

    if (self->race_set_handler && outer && self->winner) {
        self->race_set_handler = 0;
        cbh_init(self->winner, outer);
        self->race_set_hr = (*(const IAggIdVtbl *const *)outer)->SetHandler(outer, self->winner);
        cbh_inner_release(self->winner);
    }
    if (self->release_outer_in_create && outer) {
        self->release_outer_in_create = 0;
        (*(const IUnknownVtbl *const *)outer)->Release(outer);
    }
    if (self->revoke_page_in_create) {
        DWORD oldp = 0;
        VirtualProtect(self->revoke_page_in_create, 4096, PAGE_READONLY, &oldp);
        self->revoke_page_in_create = NULL;
    }

    cbh_init(self->primary, outer);
    *out = self->primary;
    return G_S_OK;
}

static HRESULT WINAPI cbf_lock_server(void *iface, BOOL fLock) {
    (void)iface;
    (void)fLock;
    return G_S_OK;
}

static const IClassFactoryVtbl g_cbf_vtbl = {
    cbf_qi,
    cbf_add_ref,
    cbf_release,
    cbf_create_instance,
    cbf_lock_server,
};

typedef struct CallbackOuter {
    const IUnknownVtbl *vtbl;
    LONG refs;
    void *inner;
    int reenter_inner_qi_on_addref;
    HRESULT reenter_qi_hr;
    void *reenter_qi_out;
    int release_inner_on_zero;
    ULONG inner_rel_ret;
    void *revoke_page_on_addref;
} CallbackOuter;

static ULONG WINAPI cbo_add_ref(void *iface) {
    CallbackOuter *self = (CallbackOuter *)iface;
    ULONG r = (ULONG)InterlockedIncrement(&self->refs);
    if (self->reenter_inner_qi_on_addref && self->inner) {
        self->reenter_inner_qi_on_addref = 0;
        const IUnknownVtbl *ivt = *(const IUnknownVtbl *const *)self->inner;
        void *u = NULL;
        self->reenter_qi_hr = ivt->QueryInterface(self->inner, &G_IID_IUnknown, &u);
        self->reenter_qi_out = u;
        if (self->reenter_qi_hr == G_S_OK && u != NULL) {
            ivt->Release(u);
        }
    }
    if (self->revoke_page_on_addref) {
        DWORD oldp = 0;
        VirtualProtect(self->revoke_page_on_addref, 4096, PAGE_READONLY, &oldp);
        self->revoke_page_on_addref = NULL;
    }
    return r;
}

static ULONG WINAPI cbo_release(void *iface) {
    CallbackOuter *self = (CallbackOuter *)iface;
    LONG rem = InterlockedDecrement(&self->refs);
    if (rem == 0 && self->release_inner_on_zero && self->inner) {
        self->release_inner_on_zero = 0;
        self->inner_rel_ret = (*(const IUnknownVtbl *const *)self->inner)->Release(self->inner);
    }
    return (ULONG)rem;
}

static HRESULT WINAPI cbo_qi(void *iface, const GUID *riid, void **out) {
    CallbackOuter *self = (CallbackOuter *)iface;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!riid) return G_E_POINTER;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_Custom)) {
        cbo_add_ref(iface);
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static const IUnknownVtbl g_cbo_vtbl = { cbo_qi, cbo_add_ref, cbo_release };

// ============================================================================
// Cross-thread STA / MTA worker contexts
// ============================================================================

typedef struct StaProbeCtx {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    void *sta_unk;
    void *sta_pm;
    void *sta_marshal;
    void *stream;
    HRESULT hr_qi;
    HRESULT hr_mqi;
    HRESULT hr_lock;
    HRESULT hr_create_srv;
    HRESULT hr_unmarshal;
    HRESULT hr_disc_obj;
} StaProbeCtx;

static DWORD WINAPI sta_probe_thread(LPVOID param) {
    StaProbeCtx *c = (StaProbeCtx *)param;
    if (c->pCoInitializeEx(NULL, G_COINIT_STA) < 0) return 1;

    void *p = NULL;
    c->hr_qi = (*(const IUnknownVtbl *const *)c->sta_unk)->QueryInterface(c->sta_unk, &G_IID_IUnknown, &p);

    G_MULTI_QI mqi = { &G_IID_IUnknown, NULL, G_E_FAIL };
    c->hr_mqi = (*(const IMultiQIVtbl *const *)c->sta_unk)->QueryMultipleInterfaces(c->sta_unk, 1, &mqi);

    const IProxyManagerVtbl *pm_vt = *(const IProxyManagerVtbl *const *)c->sta_pm;
    c->hr_lock = pm_vt->LockConnection(c->sta_pm, TRUE, FALSE);
    c->hr_create_srv = pm_vt->CreateServer(c->sta_pm, &G_CLSID_Bound, 1, NULL);

    const IMarshalVtbl *m_vt = *(const IMarshalVtbl *const *)c->sta_marshal;
    c->hr_unmarshal = m_vt->UnmarshalInterface(c->sta_marshal, c->stream, &G_IID_IUnknown, &p);
    c->hr_disc_obj = m_vt->DisconnectObject(c->sta_marshal, 0);

    c->pCoUninitialize();
    return 0;
}

typedef struct MtaWorkerCtx {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    fn_InternalCreateIdentityHandler pInternalCreateIdentityHandler;
    void *mta_unk;
    HRESULT hr_qi;
    HRESULT hr_lock;
} MtaWorkerCtx;

static DWORD WINAPI mta_peer_thread(LPVOID param) {
    MtaWorkerCtx *c = (MtaWorkerCtx *)param;
    if (c->pCoInitializeEx(NULL, G_COINIT_MTA) < 0) return 1;
    void *pm = NULL;
    c->hr_qi = (*(const IUnknownVtbl *const *)c->mta_unk)->QueryInterface(c->mta_unk, &G_IID_IProxyManager, &pm);
    if (c->hr_qi == G_S_OK && pm != NULL) {
        c->hr_lock = (*(const IProxyManagerVtbl *const *)pm)->LockConnection(pm, TRUE, FALSE);
        (*(const IUnknownVtbl *const *)pm)->Release(pm);
    }
    c->pCoUninitialize();
    return 0;
}

static DWORD WINAPI mta_owner_thread(LPVOID param) {
    MtaWorkerCtx *c = (MtaWorkerCtx *)param;
    if (c->pCoInitializeEx(NULL, G_COINIT_MTA) < 0) return 1;
    HRESULT hr = c->pInternalCreateIdentityHandler(NULL, &G_IID_IUnknown, &c->mta_unk);
    if (hr != G_S_OK || !c->mta_unk) {
        c->pCoUninitialize();
        return 2;
    }
    HANDLE peer = CreateThread(NULL, 0, mta_peer_thread, c, 0, NULL);
    if (!peer) {
        (*(const IUnknownVtbl *const *)c->mta_unk)->Release(c->mta_unk);
        c->mta_unk = NULL;
        c->pCoUninitialize();
        return 3;
    }
    WaitForSingleObject(peer, 10000);
    CloseHandle(peer);
    c->pCoUninitialize();
    return 0;
}

int main(void) {
    CHECK(sizeof(G_MULTI_QI) == 24);

    HMODULE combase = LoadLibraryA("combase.dll");
    CHECK(combase != NULL);
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(ole32 != NULL);

    GET(combase, fn_InternalCreateCAggId, InternalCreateCAggId);
    GET(combase, fn_InternalCreateIdentityHandler, InternalCreateIdentityHandler);
    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(combase, fn_CoRevokeClassObject, CoRevokeClassObject);
    GET(combase, fn_CoMarshalInterface, CoMarshalInterface);
    GET(ole32, fn_CreateStreamOnHGlobal, CreateStreamOnHGlobal);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);

    // ------------------------------------------------------------------------
    // 1. Parameter, unaligned buffer, and read-only page validation
    // ------------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0xdeadbeefULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, NULL) == G_E_POINTER);
        CHECK(pInternalCreateCAggId(NULL, &out) == G_E_POINTER);
        CHECK(out == NULL);

        out = (void *)(uintptr_t)0xdeadbeefULL;
        CHECK(pInternalCreateIdentityHandler(NULL, &G_IID_IUnknown, NULL) == G_E_POINTER);
        CHECK(pInternalCreateIdentityHandler(NULL, NULL, &out) == G_E_POINTER);
        CHECK(out == NULL);

        // Read-only output page must fail with E_POINTER without crashing.
        void *ro = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro, 4096, PAGE_READONLY, &old_prot));
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, (void **)ro) == G_E_POINTER);
        CHECK(pInternalCreateIdentityHandler(NULL, &G_IID_IUnknown, (void **)ro) == G_E_POINTER);
        CHECK(VirtualFree(ro, 0, MEM_RELEASE));

        // Unaligned CLSID/IID input + unaligned output slot succeed cleanly.
        unsigned char unaligned_buf[64];
        memset(unaligned_buf, 0, sizeof(unaligned_buf));
        memcpy(unaligned_buf + 1, &G_CLSID_Bound, sizeof(GUID));
        CHECK(pInternalCreateCAggId((const GUID *)(unaligned_buf + 1), (void **)(unaligned_buf + 19)) == G_S_OK);
        void *u_agg = NULL;
        memcpy(&u_agg, unaligned_buf + 19, sizeof(void *));
        CHECK(u_agg != NULL);
        CHECK((*(const IUnknownVtbl *const *)u_agg)->Release(u_agg) == 0);

        memcpy(unaligned_buf + 3, &G_IID_IUnknown, sizeof(GUID));
        CHECK(pInternalCreateIdentityHandler(NULL, (const GUID *)(unaligned_buf + 3), (void **)(unaligned_buf + 21)) == G_S_OK);
        void *u_id = NULL;
        memcpy(&u_id, unaligned_buf + 21, sizeof(void *));
        CHECK(u_id != NULL);
        CHECK((*(const IUnknownVtbl *const *)u_id)->Release(u_id) == 0);
    }

    // ------------------------------------------------------------------------
    // 2. InternalCreateCAggId: identity, IStdIdentity, SetHandler, IMultiQI
    // ------------------------------------------------------------------------
    {
        void *agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        const IAggIdVtbl *agg_vt = *(const IAggIdVtbl *const *)agg;

        // Private ProcessView shell cannot be freed via HeapFree.
        CHECK(!HeapFree(GetProcessHeap(), 0, agg));

        void *unk = NULL, *mqi = NULL, *agg_ifc = NULL, *std_id = NULL;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_IUnknown, &unk) == G_S_OK && unk == agg);
        CHECK(agg_vt->QueryInterface(agg, &G_IID_IMultiQI, &mqi) == G_S_OK && mqi == agg);
        CHECK(agg_vt->QueryInterface(agg, &G_IID_IAggregatedIdentity, &agg_ifc) == G_S_OK && agg_ifc == agg);
        CHECK(agg_vt->QueryInterface(agg, &G_IID_IStdIdentity, &std_id) == G_S_OK && std_id != NULL && std_id != agg);
        CHECK(!HeapFree(GetProcessHeap(), 0, std_id));

        // Inner IStdIdentity delegates QI/AddRef/Release back to CAggId and has 0x801 flags.
        const IProxyManagerVtbl *pm_vt = *(const IProxyManagerVtbl *const *)std_id;
        void *back = NULL;
        CHECK(pm_vt->QueryInterface(std_id, &G_IID_IUnknown, &back) == G_S_OK && back == agg);
        CHECK(pm_vt->IsConnected(std_id) == FALSE);
        CHECK(pm_vt->GetConnectionStatus(std_id) == G_S_OK);
        CHECK(pm_vt->CreateServer(std_id, &G_CLSID_Bound, 1, NULL) == G_E_NOTIMPL);
        CHECK(pm_vt->LockConnection(std_id, TRUE, FALSE) == G_E_NOTIMPL);
        pm_vt->Disconnect(std_id);
        CHECK(pm_vt->IsConnected(std_id) == FALSE);
        agg_vt->Release(back);

        // IAggregatedIdentity::SetHandler once-only atomic binding.
        CHECK(agg_vt->SetHandler(agg, NULL) == G_E_INVALIDARG);
        GuestHandler h1, h2;
        gh_init(&h1, agg);
        gh_init(&h2, agg);
        CHECK(agg_vt->SetHandler(agg, &h1) == G_S_OK);
        CHECK(h1.refs == 2);
        CHECK(agg_vt->SetHandler(agg, &h2) == G_E_FAIL);
        CHECK(h2.refs == 1);
        // Drop local creator refs; h1 remains owned by CAggId.
        CHECK(gh_inner_release(&h1) == 1 && h1.destroyed == 0);
        CHECK(gh_inner_release(&h2) == 0 && h2.destroyed == 1);

        // Delegated custom interface preserves controlling CAggId identity.
        void *custom = NULL;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_Custom, &custom) == G_S_OK && custom != NULL);
        void *custom_unk = NULL;
        CHECK((*(const IUnknownVtbl *const *)custom)->QueryInterface(custom, &G_IID_IUnknown, &custom_unk) == G_S_OK);
        CHECK(custom_unk == agg);
        agg_vt->Release(custom_unk);
        (*(const IUnknownVtbl *const *)custom)->Release(custom);

        // IMultiQI: local-only batch does not call handler's IMultiQI.
        G_MULTI_QI local_batch[2] = {
            { &G_IID_IUnknown, NULL, G_E_FAIL },
            { &G_IID_IStdIdentity, NULL, G_E_FAIL },
        };
        CHECK(agg_vt->QueryMultipleInterfaces(agg, 2, local_batch) == G_S_OK);
        CHECK(local_batch[0].hr == G_S_OK && local_batch[0].pItf == agg);
        CHECK(local_batch[1].hr == G_S_OK && local_batch[1].pItf == std_id);
        CHECK(h1.mqi_calls == 0);
        agg_vt->Release(local_batch[0].pItf);
        pm_vt->Release(local_batch[1].pItf);

        // IMultiQI: mixed local + delegated custom + missing.
        G_MULTI_QI mixed[3] = {
            { &G_IID_IAggregatedIdentity, NULL, G_E_FAIL },
            { &G_IID_Custom, NULL, G_E_FAIL },
            { &G_IID_Missing, NULL, G_E_FAIL },
        };
        CHECK(agg_vt->QueryMultipleInterfaces(agg, 3, mixed) == G_S_FALSE);
        CHECK(h1.mqi_calls == 1);
        CHECK(mixed[0].hr == G_S_OK && mixed[0].pItf == agg);
        CHECK(mixed[1].hr == G_S_OK && mixed[1].pItf != NULL);
        CHECK(mixed[2].hr == G_E_NOINTERFACE && mixed[2].pItf == NULL);
        agg_vt->Release(mixed[0].pItf);
        (*(const IUnknownVtbl *const *)mixed[1].pItf)->Release(mixed[1].pItf);

        // Final Release drops owned handler.
        pm_vt->Release(std_id);
        agg_vt->Release(agg_ifc);
        agg_vt->Release(mqi);
        agg_vt->Release(unk);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(h1.destroyed == 1);
    }

    // ------------------------------------------------------------------------
    // 3. CAggId lazy CreateHandler via CoRegisterClassObject(CLSCTX_INPROC_HANDLER)
    // ------------------------------------------------------------------------
    {
        GuestHandler lazy_h;
        memset(&lazy_h, 0, sizeof(lazy_h));
        LazyFactory fac = { &g_lf_vtbl, 1, 0, NULL, &lazy_h };
        DWORD cookie = 0;
        CHECK(pCoRegisterClassObject(&G_CLSID_Lazy, &fac, G_CLSCTX_INPROC_HANDLER, G_REGCLS_MULTIPLEUSE, &cookie) == G_S_OK);

        void *lazy_agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Lazy, &lazy_agg) == G_S_OK && lazy_agg != NULL);
        const IAggIdVtbl *vt = *(const IAggIdVtbl *const *)lazy_agg;
        CHECK(fac.create_calls == 0);

        void *c1 = NULL;
        CHECK(vt->QueryInterface(lazy_agg, &G_IID_Custom, &c1) == G_S_OK && c1 != NULL);
        CHECK(fac.create_calls == 1 && fac.seen_outer == lazy_agg);

        // Second QI reuses bound handler; SetHandler now fails with E_FAIL.
        void *c2 = NULL;
        CHECK(vt->QueryInterface(lazy_agg, &G_IID_Custom, &c2) == G_S_OK && c2 == c1);
        CHECK(fac.create_calls == 1);
        GuestHandler extra;
        gh_init(&extra, lazy_agg);
        CHECK(vt->SetHandler(lazy_agg, &extra) == G_E_FAIL);
        CHECK(gh_inner_release(&extra) == 0);

        (*(const IUnknownVtbl *const *)c2)->Release(c2);
        (*(const IUnknownVtbl *const *)c1)->Release(c1);
        CHECK(vt->Release(lazy_agg) == 0);
        CHECK(lazy_h.destroyed == 1);

        CHECK(pCoRevokeClassObject(cookie) == G_S_OK);
        CHECK(lf_release(&fac) == 0);

        // Unregistered CLSID fails lazy CreateHandler with REGDB_E_CLASSNOTREG.
        void *unreg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Unreg, &unreg) == G_S_OK);
        void *none = (void *)(uintptr_t)1;
        CHECK((*(const IUnknownVtbl *const *)unreg)->QueryInterface(unreg, &G_IID_Custom, &none) == G_REGDB_E_CLASSNOTREG);
        CHECK(none == NULL);
        CHECK((*(const IUnknownVtbl *const *)unreg)->Release(unreg) == 0);
    }

    // ------------------------------------------------------------------------
    // 4. InternalCreateIdentityHandler standalone: all 11 interfaces + IMarshal
    // ------------------------------------------------------------------------
    {
        void *unk = NULL;
        CHECK(pInternalCreateIdentityHandler(NULL, &G_IID_IUnknown, &unk) == G_S_OK && unk != NULL);
        CHECK(!HeapFree(GetProcessHeap(), 0, unk));
        const IUnknownVtbl *u_vt = *(const IUnknownVtbl *const *)unk;

        void *m1 = NULL, *m2 = NULL, *sid = NULL, *pm = NULL, *mqi = NULL;
        void *cs = NULL, *opt = NULL, *cf = NULL, *fg = NULL, *psi = NULL;
        CHECK(u_vt->QueryInterface(unk, &G_IID_IMarshal, &m1) == G_S_OK && m1 != NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IMarshal2, &m2) == G_S_OK && m2 == m1);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IStdIdentity, &sid) == G_S_OK && sid != NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IProxyManager, &pm) == G_S_OK && pm == sid);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IMultiQI, &mqi) == G_S_OK && mqi == unk);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IClientSecurity, &cs) == G_S_OK && cs != NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IRpcOptions, &opt) == G_S_OK && opt != NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_ICallFactory, &cf) == G_S_OK && cf != NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IForegroundTransfer, &fg) == G_S_OK && fg != NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IProxyServerIdentity, &psi) == G_S_OK && psi != NULL);

        // Canonical identity back to IUnknown from outer interfaces.
        void *u_back = NULL;
        CHECK((*(const IUnknownVtbl *const *)pm)->QueryInterface(pm, &G_IID_IUnknown, &u_back) == G_S_OK && u_back == unk);
        u_vt->Release(u_back);

        // Standalone rejects IInternalUnknown, IAgileObject, INoMarshal, IAggregatedIdentity, IServerSecurity.
        void *rej = (void *)(uintptr_t)1;
        CHECK(u_vt->QueryInterface(unk, &G_IID_IInternalUnknown, &rej) == G_E_NOINTERFACE && rej == NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IAgileObject, &rej) == G_E_NOINTERFACE && rej == NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_INoMarshal, &rej) == G_E_NOINTERFACE && rej == NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IAggregatedIdentity, &rej) == G_E_NOINTERFACE && rej == NULL);
        CHECK(u_vt->QueryInterface(unk, &G_IID_IServerSecurity, &rej) == G_E_NOINTERFACE && rej == NULL);

        // Standalone creation with unsupported IID fails cleanly without leaking.
        CHECK(pInternalCreateIdentityHandler(NULL, &G_IID_Missing, &rej) == G_E_NOINTERFACE && rej == NULL);

        // IProxyManager (0x401)
        const IProxyManagerVtbl *pm_vt = *(const IProxyManagerVtbl *const *)pm;
        CHECK(pm_vt->IsConnected(pm) == FALSE);
        CHECK(pm_vt->GetConnectionStatus(pm) == G_S_OK);
        CHECK(pm_vt->CreateServer(pm, &G_CLSID_Bound, 1, NULL) == G_CO_E_NOT_SUPPORTED);
        CHECK(pm_vt->LockConnection(pm, TRUE, FALSE) == G_S_OK);
        CHECK(pm_vt->LockConnection(pm, FALSE, FALSE) == G_CO_E_OBJNOTCONNECTED);

        // IMarshal: GetUnmarshalClass, GetMarshalSizeMax, local UnmarshalInterface & ReleaseMarshalData
        const IMarshalVtbl *m_vt = *(const IMarshalVtbl *const *)m1;
        GUID ucls;
        memset(&ucls, 0, sizeof(ucls));
        CHECK(m_vt->GetUnmarshalClass(m1, &G_IID_IUnknown, unk, G_MSHCTX_INPROC, NULL, 0, &ucls) == G_S_OK);
        CHECK(guid_eq(&ucls, &G_CLSID_StdMarshal));
        DWORD msize = 0;
        CHECK(m_vt->GetMarshalSizeMax(m1, &G_IID_IUnknown, unk, G_MSHCTX_INPROC, NULL, 0, &msize) == G_S_OK);
        CHECK(msize == 88);

        GuestOuter local_target = { &g_outer_vtbl, 1, 0, 0, 0 };
        void *stm = NULL;
        CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &stm) == G_S_OK && stm != NULL);
        CHECK(pCoMarshalInterface(stm, &G_IID_IUnknown, &local_target, G_MSHCTX_INPROC, NULL, 0) == G_S_OK);
        LARGE_INTEGER zero_pos;
        zero_pos.QuadPart = 0;
        CHECK((*(const IStreamVtbl *const *)stm)->Seek(stm, zero_pos, 0, NULL) == G_S_OK);

        void *unm = NULL;
        CHECK(m_vt->UnmarshalInterface(m1, stm, &G_IID_IUnknown, &unm) == G_S_OK && unm == &local_target);
        CHECK(outer_release(unm) == 1);
        (*(const IUnknownVtbl *const *)stm)->Release(stm);

        // ReleaseMarshalData consumes a marshaled local stream cleanly.
        void *stm2 = NULL;
        CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &stm2) == G_S_OK && stm2 != NULL);
        CHECK(pCoMarshalInterface(stm2, &G_IID_IUnknown, &local_target, G_MSHCTX_INPROC, NULL, 0) == G_S_OK);
        CHECK((*(const IStreamVtbl *const *)stm2)->Seek(stm2, zero_pos, 0, NULL) == G_S_OK);
        CHECK(m_vt->MarshalInterface(m1, stm2, &G_IID_IUnknown, unk, G_MSHCTX_INPROC, NULL, 0) == G_CO_E_OBJNOTCONNECTED);
        CHECK(m_vt->ReleaseMarshalData(m1, stm2) == G_S_OK);
        (*(const IUnknownVtbl *const *)stm2)->Release(stm2);
        CHECK(outer_release(&local_target) == 0);
        CHECK(m_vt->DisconnectObject(m1, 0) == G_S_OK);

        // IMultiQI standalone
        const IMultiQIVtbl *mqi_vt = *(const IMultiQIVtbl *const *)mqi;
        CHECK(mqi_vt->QueryMultipleInterfaces(mqi, 0, NULL) == G_S_OK);
        G_MULTI_QI all_ok[2] = {
            { &G_IID_IMarshal, NULL, G_E_FAIL },
            { &G_IID_IProxyManager, NULL, G_E_FAIL },
        };
        CHECK(mqi_vt->QueryMultipleInterfaces(mqi, 2, all_ok) == G_S_OK);
        CHECK(all_ok[0].hr == G_S_OK && all_ok[0].pItf == m1);
        CHECK(all_ok[1].hr == G_S_OK && all_ok[1].pItf == pm);
        m_vt->Release(all_ok[0].pItf);
        pm_vt->Release(all_ok[1].pItf);

        G_MULTI_QI all_miss[1] = { { &G_IID_Missing, NULL, G_S_OK } };
        CHECK(mqi_vt->QueryMultipleInterfaces(mqi, 1, all_miss) == G_E_NOINTERFACE);
        CHECK(all_miss[0].hr == G_E_NOINTERFACE && all_miss[0].pItf == NULL);

        // Disconnected sub-interfaces
        const IProxyServerIdentityVtbl *psi_vt = *(const IProxyServerIdentityVtbl *const *)psi;
        DWORD spid = 0x1234u;
        CHECK(psi_vt->GetServerProcessId(psi, &spid) == G_CO_E_OBJNOTCONNECTED && spid == 0);
        HANDLE sh = (HANDLE)(uintptr_t)1;
        CHECK(psi_vt->GetServerProcessHandle(psi, 0x1000, FALSE, &sh) == G_CO_E_OBJNOTCONNECTED && sh == NULL);

        const IForegroundTransferVtbl *fg_vt = *(const IForegroundTransferVtbl *const *)fg;
        CHECK(fg_vt->AllowForegroundTransfer(fg, NULL) == G_CO_E_OBJNOTCONNECTED);

        const IRpcOptionsVtbl *opt_vt = *(const IRpcOptionsVtbl *const *)opt;
        CHECK(opt_vt->Set(opt, unk, 99, 0) == G_E_INVALIDARG);
        CHECK(opt_vt->Set(opt, unk, 1, 0) == G_E_NOINTERFACE);
        ULONG_PTR opt_val = 0;
        CHECK(opt_vt->Query(opt, unk, 99, &opt_val) == G_E_INVALIDARG);
        CHECK(opt_vt->Query(opt, unk, 2, &opt_val) == G_E_NOINTERFACE);

        const IClientSecurityVtbl *cs_vt = *(const IClientSecurityVtbl *const *)cs;
        DWORD authn = 0;
        CHECK(cs_vt->QueryBlanket(cs, unk, &authn, NULL, NULL, NULL, NULL, NULL, NULL) == G_E_NOINTERFACE);
        CHECK(authn == 10);
        CHECK(cs_vt->SetBlanket(cs, unk, 10, 0, NULL, 0, 0, NULL, 0) == G_E_NOINTERFACE);
        void *copied = (void *)(uintptr_t)1;
        CHECK(cs_vt->CopyProxy(cs, unk, &copied) == G_E_NOINTERFACE && copied == NULL);

        const ICallFactoryVtbl *cf_vt = *(const ICallFactoryVtbl *const *)cf;
        void *call_obj = (void *)(uintptr_t)1;
        CHECK(cf_vt->CreateCall(cf, &G_IID_Custom, unk, &G_IID_Custom, &call_obj) == G_E_INVALIDARG && call_obj == NULL);
        CHECK(cf_vt->CreateCall(cf, &G_IID_Custom, NULL, &G_IID_IUnknown, &call_obj) == G_E_NOINTERFACE && call_obj == NULL);

        // Cross-thread STA apartment affinity check (RPC_E_WRONG_THREAD)
        void *probe_stm = NULL;
        CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &probe_stm) == G_S_OK);
        StaProbeCtx ctx;
        memset(&ctx, 0, sizeof(ctx));
        ctx.pCoInitializeEx = pCoInitializeEx;
        ctx.pCoUninitialize = pCoUninitialize;
        ctx.sta_unk = unk;
        ctx.sta_pm = pm;
        ctx.sta_marshal = m1;
        ctx.stream = probe_stm;
        HANDLE th = CreateThread(NULL, 0, sta_probe_thread, &ctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
        CloseHandle(th);
        (*(const IUnknownVtbl *const *)probe_stm)->Release(probe_stm);
        CHECK(ctx.hr_qi == G_RPC_E_WRONG_THREAD);
        CHECK(ctx.hr_mqi == G_RPC_E_WRONG_THREAD);
        CHECK(ctx.hr_lock == G_RPC_E_WRONG_THREAD);
        CHECK(ctx.hr_create_srv == G_RPC_E_WRONG_THREAD);
        CHECK(ctx.hr_unmarshal == G_RPC_E_WRONG_THREAD);
        CHECK(ctx.hr_disc_obj == G_RPC_E_WRONG_THREAD);

        // Release standalone identity
        psi_vt->Release(psi);
        fg_vt->Release(fg);
        cf_vt->Release(cf);
        opt_vt->Release(opt);
        cs_vt->Release(cs);
        mqi_vt->Release(mqi);
        pm_vt->Release(pm);
        pm_vt->Release(sid);
        m_vt->Release(m2);
        m_vt->Release(m1);
        CHECK(u_vt->Release(unk) == 0);
    }

    // ------------------------------------------------------------------------
    // 5. InternalCreateIdentityHandler aggregated (ole32!CreateRemoteHandler)
    // ------------------------------------------------------------------------
    {
        GuestOuter outer = { &g_outer_vtbl, 1, 0, 0, 0 };
        void *inner = NULL;
        CHECK(pInternalCreateIdentityHandler(&outer, &G_IID_IMarshal, &inner) == G_E_INVALIDARG && inner == NULL);
        CHECK(pInternalCreateIdentityHandler(&outer, &G_IID_Missing, &inner) == G_E_NOINTERFACE && inner == NULL);
        CHECK(pInternalCreateIdentityHandler(&outer, &G_IID_IUnknown, &inner) == G_S_OK && inner != NULL);
        CHECK(!HeapFree(GetProcessHeap(), 0, inner));
        const IUnknownVtbl *in_vt = *(const IUnknownVtbl *const *)inner;

        // Non-delegating inner IUnknown increments inner refcount, NOT outer.
        void *in_unk = NULL;
        LONG adds_before = outer.add_calls;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IUnknown, &in_unk) == G_S_OK && in_unk == inner);
        CHECK(outer.add_calls == adds_before);
        in_vt->Release(in_unk);

        // Retail 0xf730a: aggregated CInternalUnk::QI rejects IMultiQI/IRpcOptions/IClientSecurity.
        void *rej = (void *)(uintptr_t)1;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IMultiQI, &rej) == G_E_NOINTERFACE && rej == NULL);
        CHECK(in_vt->QueryInterface(inner, &G_IID_IRpcOptions, &rej) == G_E_NOINTERFACE && rej == NULL);
        CHECK(in_vt->QueryInterface(inner, &G_IID_IClientSecurity, &rej) == G_E_NOINTERFACE && rej == NULL);

        // Aggregated CInternalUnk::QI exposes IMarshal & IProxyManager (delegating to outer).
        void *agg_m = NULL;
        adds_before = outer.add_calls;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IMarshal, &agg_m) == G_S_OK && agg_m != NULL);
        CHECK(outer.add_calls == adds_before + 1);
        void *via_outer = NULL;
        CHECK((*(const IUnknownVtbl *const *)agg_m)->QueryInterface(agg_m, &G_IID_Custom, &via_outer) == G_S_OK);
        CHECK(via_outer == &outer && outer.qi_calls >= 1);
        outer_release(via_outer);
        (*(const IUnknownVtbl *const *)agg_m)->Release(agg_m);

        // IInternalUnknown::QueryInternalInterface exposes internal interfaces.
        void *iiu = NULL;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IInternalUnknown, &iiu) == G_S_OK && iiu != NULL);
        const IInternalUnknownVtbl *iiu_vt = *(const IInternalUnknownVtbl *const *)iiu;

        void *q_mqi = NULL, *q_pm = NULL, *q_opt = NULL;
        adds_before = outer.add_calls;
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IMultiQI, &q_mqi) == G_S_OK && q_mqi == inner);
        CHECK(outer.add_calls == adds_before); // non-delegating
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IProxyManager, &q_pm) == G_S_OK && q_pm != NULL);
        CHECK(outer.add_calls == adds_before + 1); // delegating
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IRpcOptions, &q_opt) == G_S_OK && q_opt != NULL);
        CHECK(outer.add_calls == adds_before + 2); // delegating
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_Missing, &rej) == G_E_NOINTERFACE && rej == NULL);

        (*(const IUnknownVtbl *const *)q_opt)->Release(q_opt);
        (*(const IUnknownVtbl *const *)q_pm)->Release(q_pm);
        in_vt->Release(q_mqi);
        iiu_vt->Release(iiu);
        CHECK(in_vt->Release(inner) == 0);
        CHECK(outer_release(&outer) == 0);
    }

    // ------------------------------------------------------------------------
    // 6. MTA cross-thread sharing succeeds; STA calling MTA fails WRONG_THREAD
    // ------------------------------------------------------------------------
    {
        MtaWorkerCtx mctx;
        memset(&mctx, 0, sizeof(mctx));
        mctx.pCoInitializeEx = pCoInitializeEx;
        mctx.pCoUninitialize = pCoUninitialize;
        mctx.pInternalCreateIdentityHandler = pInternalCreateIdentityHandler;
        HANDLE owner_th = CreateThread(NULL, 0, mta_owner_thread, &mctx, 0, NULL);
        CHECK(owner_th != NULL);
        CHECK(WaitForSingleObject(owner_th, 10000) == WAIT_OBJECT_0);
        CloseHandle(owner_th);
        CHECK(mctx.mta_unk != NULL);
        CHECK(mctx.hr_qi == G_S_OK);
        CHECK(mctx.hr_lock == G_S_OK);

        // Main STA thread calling MTA identity gets RPC_E_WRONG_THREAD.
        void *p = NULL;
        CHECK((*(const IUnknownVtbl *const *)mctx.mta_unk)->QueryInterface(mctx.mta_unk, &G_IID_IUnknown, &p) == G_RPC_E_WRONG_THREAD);
        CHECK((*(const IUnknownVtbl *const *)mctx.mta_unk)->Release(mctx.mta_unk) == 0);
    }

    // ------------------------------------------------------------------------
    // 7. Stale handler refusal and invalid SetHandler non-poisoning
    // ------------------------------------------------------------------------
    {
        void *noacc = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(noacc != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(noacc, 4096, PAGE_NOACCESS, &old_prot));

        // 7a. Invalid/inaccessible SetHandler refuses without poisoning binding.
        void *agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        const IAggIdVtbl *agg_vt = *(const IAggIdVtbl *const *)agg;
        BadVtblObj bad_obj = { noacc };
        CHECK(agg_vt->SetHandler(agg, noacc) < 0);
        CHECK(agg_vt->SetHandler(agg, &bad_obj) < 0);
        GuestHandler ok_h;
        gh_init(&ok_h, agg);
        CHECK(agg_vt->SetHandler(agg, &ok_h) == G_S_OK);
        CHECK(gh_inner_release(&ok_h) == 1 && ok_h.destroyed == 0);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(ok_h.destroyed == 1);

        // 7b. Bound handler revoked to PAGE_NOACCESS refuses delegated QI/MQI and releases safely.
        void *stale_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(stale_page != NULL);
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        GuestHandler *stale_h = (GuestHandler *)stale_page;
        gh_init(stale_h, agg);
        CHECK(agg_vt->SetHandler(agg, stale_h) == G_S_OK);
        CHECK(gh_inner_release(stale_h) == 1);
        CHECK(VirtualProtect(stale_page, 4096, PAGE_NOACCESS, &old_prot));

        void *u = NULL;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_IUnknown, &u) == G_S_OK && u == agg);
        agg_vt->Release(u);

        void *out = (void *)(uintptr_t)1;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_Custom, &out) < 0 && out == NULL);
        G_MULTI_QI stale_mqi[1] = { { &G_IID_Custom, NULL, G_S_OK } };
        CHECK(agg_vt->QueryMultipleInterfaces(agg, 1, stale_mqi) < 0 && stale_mqi[0].pItf == NULL);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(VirtualFree(stale_page, 0, MEM_RELEASE));

        // 7c. Handler returning an inaccessible IMultiQI pointer is refused safely.
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        BadMqiHandler bmh = { &g_bmh_vtbl, noacc, 1, 0 };
        CHECK(agg_vt->SetHandler(agg, &bmh) == G_S_OK);
        CHECK(bmh_release(&bmh) == 1);
        G_MULTI_QI bad_mqi[1] = { { &G_IID_Custom, NULL, G_S_OK } };
        CHECK(agg_vt->QueryMultipleInterfaces(agg, 1, bad_mqi) < 0 && bad_mqi[0].pItf == NULL);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(bmh.destroyed == 1);

        CHECK(VirtualFree(noacc, 0, MEM_RELEASE));
    }

    // ------------------------------------------------------------------------
    // 8. Stale outer refusal on aggregated CStdIdentity
    // ------------------------------------------------------------------------
    {
        void *noacc = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(noacc != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(noacc, 4096, PAGE_NOACCESS, &old_prot));

        // 8a. Inaccessible pUnkOuter rejected at creation.
        void *out = (void *)(uintptr_t)1;
        CHECK(pInternalCreateIdentityHandler(noacc, &G_IID_IUnknown, &out) < 0 && out == NULL);
        BadVtblObj bad_outer = { noacc };
        out = (void *)(uintptr_t)1;
        CHECK(pInternalCreateIdentityHandler(&bad_outer, &G_IID_IUnknown, &out) < 0 && out == NULL);

        // 8b. Live outer revoked to PAGE_NOACCESS after aggregation.
        void *outer_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(outer_page != NULL);
        GuestOuter *stale_outer = (GuestOuter *)outer_page;
        memset(stale_outer, 0, sizeof(*stale_outer));
        stale_outer->vtbl = &g_outer_vtbl;
        stale_outer->refs = 1;

        void *inner = NULL;
        CHECK(pInternalCreateIdentityHandler(stale_outer, &G_IID_IUnknown, &inner) == G_S_OK && inner != NULL);
        const IUnknownVtbl *in_vt = *(const IUnknownVtbl *const *)inner;
        void *agg_m = NULL, *iiu = NULL, *q_mqi = NULL;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IMarshal, &agg_m) == G_S_OK && agg_m != NULL);
        CHECK(in_vt->QueryInterface(inner, &G_IID_IInternalUnknown, &iiu) == G_S_OK && iiu != NULL);
        const IInternalUnknownVtbl *iiu_vt = *(const IInternalUnknownVtbl *const *)iiu;
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IMultiQI, &q_mqi) == G_S_OK && q_mqi == inner);

        CHECK(VirtualProtect(outer_page, 4096, PAGE_NOACCESS, &old_prot));

        // Non-delegating inner IUnknown remains valid.
        void *in_u = NULL;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IUnknown, &in_u) == G_S_OK && in_u == inner);
        in_vt->Release(in_u);

        // Outer-delegating paths refuse without crashing.
        out = (void *)(uintptr_t)1;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IMarshal, &out) < 0 && out == NULL);
        out = (void *)(uintptr_t)1;
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IProxyManager, &out) < 0 && out == NULL);
        out = (void *)(uintptr_t)1;
        CHECK((*(const IUnknownVtbl *const *)agg_m)->QueryInterface(agg_m, &G_IID_Custom, &out) < 0 && out == NULL);
        CHECK((*(const IUnknownVtbl *const *)agg_m)->AddRef(agg_m) == 0);
        CHECK((*(const IUnknownVtbl *const *)agg_m)->Release(agg_m) == 0);
        G_MULTI_QI mqi_outer[1] = { { &G_IID_IMarshal, NULL, G_S_OK } };
        CHECK((*(const IMultiQIVtbl *const *)q_mqi)->QueryMultipleInterfaces(q_mqi, 1, mqi_outer) < 0 && mqi_outer[0].pItf == NULL);

        in_vt->Release(q_mqi);
        iiu_vt->Release(iiu);
        CHECK(in_vt->Release(inner) == 0);
        CHECK(VirtualFree(outer_page, 0, MEM_RELEASE));
        CHECK(VirtualFree(noacc, 0, MEM_RELEASE));
    }

    // ------------------------------------------------------------------------
    // 9. Re-entrant COM callbacks (SetHandler, lazy CreateInstance, QI, Release)
    // ------------------------------------------------------------------------
    {
        // 9a. Handler::AddRef during SetHandler re-enters SetHandler + local QI.
        void *agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        const IAggIdVtbl *agg_vt = *(const IAggIdVtbl *const *)agg;
        CallbackHandler rh, loser;
        cbh_init(&rh, agg);
        cbh_init(&loser, agg);
        rh.on_addref_reenter_set = 1;
        rh.reenter_loser = &loser;
        HRESULT outer_hr = agg_vt->SetHandler(agg, &rh);
        CHECK(rh.reenter_qi_hr == G_S_OK && rh.reenter_qi_out == agg);
        CHECK((outer_hr == G_S_OK && rh.reenter_set_hr < 0) ||
              (outer_hr < 0 && rh.reenter_set_hr == G_S_OK));
        cbh_inner_release(&rh);
        cbh_inner_release(&loser);
        if (outer_hr == G_S_OK) {
            CHECK(rh.destroyed == 0 && loser.destroyed == 1);
        } else {
            CHECK(rh.destroyed == 1 && loser.destroyed == 0);
        }
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(rh.destroyed == 1 && loser.destroyed == 1);

        // 9b. Lazy CreateInstance racing SetHandler binds winner and releases loser.
        CallbackHandler race_loser, race_winner;
        memset(&race_loser, 0, sizeof(race_loser));
        memset(&race_winner, 0, sizeof(race_winner));
        CallbackFactory race_fac = { &g_cbf_vtbl, 1, &race_loser, &race_winner, 1, G_E_FAIL, 0, NULL };
        DWORD cookie = 0;
        CHECK(pCoRegisterClassObject(&G_CLSID_Race, &race_fac, G_CLSCTX_INPROC_HANDLER, G_REGCLS_MULTIPLEUSE, &cookie) == G_S_OK);
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Race, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        void *custom = NULL;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_Custom, &custom) == G_S_OK);
        CHECK(race_fac.race_set_hr == G_S_OK);
        CHECK(custom == &race_winner.custom_vtbl);
        CHECK(race_loser.destroyed == 1 && race_winner.destroyed == 0);
        (*(const IUnknownVtbl *const *)custom)->Release(custom);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(race_winner.destroyed == 1);
        CHECK(pCoRevokeClassObject(cookie) == G_S_OK);
        CHECK(cbf_release(&race_fac) == 0);

        // 9c-i. Lazy CreateInstance releasing caller's last ref on CAggId must not UAF handler.
        CallbackHandler drop_h;
        memset(&drop_h, 0, sizeof(drop_h));
        CallbackFactory drop_fac = { &g_cbf_vtbl, 1, &drop_h, NULL, 0, G_S_OK, 1, NULL };
        cookie = 0;
        CHECK(pCoRegisterClassObject(&G_CLSID_Drop, &drop_fac, G_CLSCTX_INPROC_HANDLER, G_REGCLS_MULTIPLEUSE, &cookie) == G_S_OK);
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Drop, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        void *miss = (void *)(uintptr_t)1;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_Missing, &miss) < 0 && miss == NULL);
        CHECK(drop_h.destroyed == 1 && drop_h.qi_after_destroy == 0);
        CHECK(pCoRevokeClassObject(cookie) == G_S_OK);
        CHECK(cbf_release(&drop_fac) == 0);

        // 9c-ii. Bound handler::QI dropping caller's last ref keeps handler alive during callback.
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        CallbackHandler self_rel_qi;
        cbh_init(&self_rel_qi, agg);
        self_rel_qi.on_qi_missing_release_outer = 1;
        CHECK(agg_vt->SetHandler(agg, &self_rel_qi) == G_S_OK);
        CHECK(cbh_inner_release(&self_rel_qi) == 1);
        miss = (void *)(uintptr_t)1;
        CHECK(agg_vt->QueryInterface(agg, &G_IID_Missing, &miss) < 0 && miss == NULL);
        CHECK(self_rel_qi.destroyed_during_cb == 0 && self_rel_qi.destroyed == 1);

        // 9c-iii. Bound handler::QI(IMultiQI) dropping caller's last ref keeps handler alive during callback.
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        CallbackHandler self_rel_mqi;
        cbh_init(&self_rel_mqi, agg);
        self_rel_mqi.on_qi_mqi_release_outer = 1;
        CHECK(agg_vt->SetHandler(agg, &self_rel_mqi) == G_S_OK);
        CHECK(cbh_inner_release(&self_rel_mqi) == 1);
        G_MULTI_QI miss_mqi[1] = { { &G_IID_Missing, NULL, G_S_OK } };
        CHECK(agg_vt->QueryMultipleInterfaces(agg, 1, miss_mqi) < 0 && miss_mqi[0].pItf == NULL);
        CHECK(self_rel_mqi.destroyed_during_cb == 0 && self_rel_mqi.destroyed == 1);

        // 9c-iv. Handler::Release re-entering CAggId during teardown refuses cleanly.
        agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        agg_vt = *(const IAggIdVtbl *const *)agg;
        CallbackHandler rel_probe;
        cbh_init(&rel_probe, agg);
        rel_probe.on_release_zero_probe_outer = 1;
        CHECK(agg_vt->SetHandler(agg, &rel_probe) == G_S_OK);
        CHECK(cbh_inner_release(&rel_probe) == 1);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(rel_probe.destroyed == 1);
        CHECK(rel_probe.rel_qi_hr < 0 && rel_probe.rel_qi_out == NULL);
        CHECK(rel_probe.rel_addref == 0 && rel_probe.rel_release == 0);

        // 9d. Re-entrant outer callbacks on aggregated CStdIdentity (AddRef->inner QI, Release->inner Release).
        CallbackOuter cbo;
        memset(&cbo, 0, sizeof(cbo));
        cbo.vtbl = &g_cbo_vtbl;
        cbo.refs = 1;
        cbo.reenter_inner_qi_on_addref = 1;
        cbo.release_inner_on_zero = 1;
        cbo.inner_rel_ret = 99u;
        void *inner = NULL;
        CHECK(pInternalCreateIdentityHandler(&cbo, &G_IID_IUnknown, &inner) == G_S_OK && inner != NULL);
        cbo.inner = inner;
        const IUnknownVtbl *in_vt = *(const IUnknownVtbl *const *)inner;
        void *agg_m = NULL;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IMarshal, &agg_m) == G_S_OK && agg_m != NULL);
        CHECK(cbo.reenter_qi_hr == G_S_OK && cbo.reenter_qi_out == inner);
        CHECK(cbo_release(&cbo) == 1);
        CHECK((*(const IUnknownVtbl *const *)agg_m)->Release(agg_m) == 0);
        CHECK(cbo.refs == 0 && cbo.inner_rel_ret == 0);
    }

    // ------------------------------------------------------------------------
    // 10. Mid-callback output revocation regressions
    // ------------------------------------------------------------------------
    {
        void *out_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(out_page != NULL);
        DWORD old_prot = 0;

        // 10a/b/c. Aggregated outer::AddRef revoking output slot during inner QI,
        // QueryInternalInterface, and IMultiQI::QueryMultipleInterfaces.
        CallbackOuter rev_outer;
        memset(&rev_outer, 0, sizeof(rev_outer));
        rev_outer.vtbl = &g_cbo_vtbl;
        rev_outer.refs = 1;
        void *inner = NULL;
        CHECK(pInternalCreateIdentityHandler(&rev_outer, &G_IID_IUnknown, &inner) == G_S_OK && inner != NULL);
        const IUnknownVtbl *in_vt = *(const IUnknownVtbl *const *)inner;
        void *iiu = NULL, *q_mqi = NULL;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IInternalUnknown, &iiu) == G_S_OK && iiu != NULL);
        const IInternalUnknownVtbl *iiu_vt = *(const IInternalUnknownVtbl *const *)iiu;
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IMultiQI, &q_mqi) == G_S_OK && q_mqi == inner);

        // 10a. CInternalUnk::QueryInterface(IMarshal)
        *(void **)out_page = (void *)(uintptr_t)0xdeadbeefULL;
        rev_outer.revoke_page_on_addref = out_page;
        CHECK(in_vt->QueryInterface(inner, &G_IID_IMarshal, (void **)out_page) < 0);
        CHECK(*(void *const *)out_page == NULL);
        CHECK(rev_outer.refs == 1);
        CHECK(VirtualProtect(out_page, 4096, PAGE_READWRITE, &old_prot));

        // 10b. IInternalUnknown::QueryInternalInterface(IProxyManager)
        *(void **)out_page = (void *)(uintptr_t)0xdeadbeefULL;
        rev_outer.revoke_page_on_addref = out_page;
        CHECK(iiu_vt->QueryInternalInterface(iiu, &G_IID_IProxyManager, (void **)out_page) < 0);
        CHECK(*(void *const *)out_page == NULL);
        CHECK(rev_outer.refs == 1);
        CHECK(VirtualProtect(out_page, 4096, PAGE_READWRITE, &old_prot));

        // 10c. IMultiQI::QueryMultipleInterfaces(IMarshal)
        G_MULTI_QI *mqi_slot = (G_MULTI_QI *)out_page;
        mqi_slot->pIID = &G_IID_IMarshal;
        mqi_slot->pItf = NULL;
        mqi_slot->hr = G_E_FAIL;
        rev_outer.revoke_page_on_addref = out_page;
        CHECK((*(const IMultiQIVtbl *const *)q_mqi)->QueryMultipleInterfaces(q_mqi, 1, mqi_slot) < 0);
        CHECK(((const G_MULTI_QI *)out_page)->pItf == NULL);
        CHECK(rev_outer.refs == 1);
        CHECK(VirtualProtect(out_page, 4096, PAGE_READWRITE, &old_prot));

        in_vt->Release(q_mqi);
        iiu_vt->Release(iiu);
        CHECK(in_vt->Release(inner) == 0);
        CHECK(cbo_release(&rev_outer) == 0);

        // 10d. Lazy CAggId::CreateInstance revoking ppv page before delegated QI.
        CallbackHandler rev_h;
        memset(&rev_h, 0, sizeof(rev_h));
        CallbackFactory rev_fac = { &g_cbf_vtbl, 1, &rev_h, NULL, 0, G_S_OK, 0, out_page };
        DWORD cookie = 0;
        CHECK(pCoRegisterClassObject(&G_CLSID_Revoke, &rev_fac, G_CLSCTX_INPROC_HANDLER, G_REGCLS_MULTIPLEUSE, &cookie) == G_S_OK);
        void *rev_agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Revoke, &rev_agg) == G_S_OK && rev_agg != NULL);
        const IAggIdVtbl *rev_vt = *(const IAggIdVtbl *const *)rev_agg;
        *(void **)out_page = (void *)(uintptr_t)0xdeadbeefULL;
        CHECK(rev_vt->QueryInterface(rev_agg, &G_IID_Custom, (void **)out_page) < 0);
        CHECK(*(void *const *)out_page == NULL);
        CHECK(rev_vt->Release(rev_agg) == 0);
        CHECK(rev_h.destroyed == 1);
        CHECK(pCoRevokeClassObject(cookie) == G_S_OK);
        CHECK(cbf_release(&rev_fac) == 0);
        CHECK(VirtualProtect(out_page, 4096, PAGE_READWRITE, &old_prot));

        // 10e. CAggId::QueryMultipleInterfaces output array revoked during handler::QI(IMultiQI).
        void *agg = NULL;
        CHECK(pInternalCreateCAggId(&G_CLSID_Bound, &agg) == G_S_OK && agg != NULL);
        const IAggIdVtbl *agg_vt = *(const IAggIdVtbl *const *)agg;
        CallbackHandler rmh;
        cbh_init(&rmh, agg);
        rmh.revoke_page_on_qi_mqi = out_page;
        CHECK(agg_vt->SetHandler(agg, &rmh) == G_S_OK);
        CHECK(cbh_inner_release(&rmh) == 1);
        mqi_slot = (G_MULTI_QI *)out_page;
        mqi_slot->pIID = &G_IID_Custom;
        mqi_slot->pItf = NULL;
        mqi_slot->hr = G_E_FAIL;
        CHECK(agg_vt->QueryMultipleInterfaces(agg, 1, mqi_slot) < 0);
        CHECK(((const G_MULTI_QI *)out_page)->pItf == NULL);
        CHECK(agg_vt->Release(agg) == 0);
        CHECK(rmh.destroyed == 1);

        CHECK(VirtualFree(out_page, 0, MEM_RELEASE));
    }

    pCoUninitialize();
    puts("PASS zero_agg477");
    return 0;
}
