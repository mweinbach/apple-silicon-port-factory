// Dynamic Win64 tests for four combase.dll extensions:
//   - NdrOleInitializeExtension   (Win10 #82 0xbb560; Win11 22621 #82 0x5e110; 26100 #82 0x14dc40)
//   - InternalCMLSendReceive      (Win10 #383 0x164c90 -> CCliModalLoop::SendReceive 0x164aac;
//                                  Win11 22621 InternalCMLSendReceive2 0x1d6cd0 -> 0x1d6b04)
//   - InternalDoATClassCreate     (Win10 #399 0x152db0; Win11 22621 #489 0x1026b0; 26100 #490 0x1921c0)
//   - InternalCallerIsAppContainer (Win11 22621 0x1b1d70 -> 0x1c86b8)
//
// Exercises real existing guest COM class and channel producers:
//   - NdrOleInitializeExtension 31-slot _NDROLE_EXTENSION_ROUTINES_TABLE & 40-slot _NDR_FWD_ROUTINES
//   - Real _NDR_FWD_ROUTINES (NdrpOleAllocate/Free, NdrpGetTypeGenCookie/FormatString,
//     RpcDllGetClassObject CLSID_TypeFactory, NdrGetBaseInterfaceFromStub) and
//     _NDROLE_EXTENSION_ROUTINES_TABLE (NdrExtGetServerObject/GetCallMethod/FreeInterfacePointer,
//     NdrExtGetComProtocolVersion, ChannelUseFixedWireRep, server transfer syntax)
//   - InternalCMLSendReceive Classic STA retry loop with IInternalChannelBuffer (slot 16)
//     and IMessageFilter::RetryRejectedCall (immediate retry, delayed message-pumping wait +
//     WM_QUIT preservation, cancel -1, no-filter reject, 0x8001FFFF auto-retry, MTA/uninit errors)
//   - InternalDoATClassCreate on dedicated gATHost STA worker thread with ole32!Ole32DllGetClassObject,
//     fwd->RpcDllGetClassObject, apartment-bound guest STA IClassFactory, and FTM-aggregated factory
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                   \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_S_OK                     ((HRESULT)0x00000000L)
#define G_S_FALSE                  ((HRESULT)0x00000001L)
#define G_E_NOTIMPL                ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE            ((HRESULT)0x80004002L)
#define G_E_POINTER                ((HRESULT)0x80004003L)
#define G_E_FAIL                   ((HRESULT)0x80004005L)
#define G_E_ACCESSDENIED           ((HRESULT)0x80070005L)
#define G_E_INVALIDARG             ((HRESULT)0x80070057L)
#define G_CLASS_E_NOAGGREGATION    ((HRESULT)0x80040110L)
#define G_CLASS_E_CLASSNOTAVAIL    ((HRESULT)0x80040111L)
#define G_CO_E_NOTINITIALIZED      ((HRESULT)0x800401F0L)
#define G_CO_E_DLLNOTFOUND         ((HRESULT)0x800401F8L)
#define G_RPC_E_CALL_REJECTED      ((HRESULT)0x80010001L)
#define G_RPC_E_RETRYLATER         ((HRESULT)0x8001010AL)
#define G_RPC_E_WRONG_THREAD       ((HRESULT)0x8001010EL)
#define G_RPC_E_CALL_COMPLETE      ((HRESULT)0x80010117L)
#define G_RPC_E_UNEXPECTED         ((HRESULT)0x8001FFFFL)

#define G_COINIT_MTA               0x0u
#define G_COINIT_STA               0x2u
#define G_APTTYPE_STA              0
#define G_APTTYPE_MAINSTA          3
#define G_MSG_PUMP_PING            (WM_USER + 0x485u)

typedef HRESULT (WINAPI *fn_NdrOleInitializeExtension)(const void **, const void **);
typedef HRESULT (WINAPI *fn_InternalCMLSendReceive)(DWORD, void *, ULONG *, void *);
typedef HRESULT (WINAPI *fn_InternalDoATClassCreate)(const void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_InternalCallerIsAppContainer)(BOOL *);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoGetApartmentType)(int *, int *);
typedef HRESULT (WINAPI *fn_CoRegisterMessageFilter)(void *, void **);
typedef HRESULT (WINAPI *fn_CoCreateFreeThreadedMarshaler)(void *, void **);
typedef HRESULT (WINAPI *fn_PFNGETCLASSOBJECT)(const GUID *, const GUID *, void **);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);

typedef struct G_IUnknownVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
} G_IUnknownVtbl;

typedef struct G_IClassFactoryVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *CreateInstance)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} G_IClassFactoryVtbl;

static const GUID G_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IID_IClassFactory =
    { 0x00000001, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IID_IMarshal =
    { 0x00000003, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IID_ITypeFactory =
    { 0x0000002E, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_CLSID_TypeFactory =
    { 0xB5866878, 0xBD99, 0x11D0, { 0xB0, 0x4B, 0x00, 0xC0, 0x4F, 0xD9, 0x15, 0x50 } };
static const GUID G_CLSID_StdGlobalInterfaceTable =
    { 0x00000323, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID G_IID_IRpcChannelBuffer2 =
    { 0x594F31D0, 0x7F19, 0x11D0, { 0xB1, 0x94, 0x00, 0xA0, 0xC9, 0x0D, 0xC8, 0xBF } };
static const GUID G_IID_IChannelProtocolBehavior =
    { 0x3165ED86, 0x3609, 0x40EE, { 0xA2, 0x12, 0xA3, 0xF5, 0x2F, 0xF1, 0xB5, 0x41 } };
static const GUID G_CLSID_GuestStaFactory =
    { 0x48501001, 0x2026, 0x4001, { 0x80, 0x01, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55 } };
static const GUID G_CLSID_GuestFtmFactory =
    { 0x48501002, 0x2026, 0x4002, { 0x80, 0x02, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55 } };
static const GUID G_CLSID_Unknown =
    { 0x48509999, 0x2026, 0x4099, { 0x80, 0x99, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55 } };

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

// ===========================================================================
// Helper objects for NdrOleInitializeExtension table tests
// ===========================================================================

typedef struct DummyComObj {
    const G_IUnknownVtbl *vtbl;
    LONG refs;
    LONG releases_seen;
} DummyComObj;

static HRESULT WINAPI dummy_qi(void *self, const GUID *riid, void **ppv) {
    DummyComObj *o = (DummyComObj *)self;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static ULONG WINAPI dummy_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((DummyComObj *)self)->refs);
}
static ULONG WINAPI dummy_release(void *self) {
    DummyComObj *o = (DummyComObj *)self;
    InterlockedIncrement(&o->releases_seen);
    return (ULONG)InterlockedDecrement(&o->refs);
}
static const G_IUnknownVtbl g_dummy_vtbl = { dummy_qi, dummy_addref, dummy_release };

static HRESULT WINAPI private_stub_qi(void *self, const GUID *iid, void **out) {
    static const GUID priv = { 0x3e0ac23f, 0xeff6, 0x41f3, {0xb4,0x4b,0xfb,0xfa,0x45,0x44,0x26,0x5f} };
    if (!guid_eq(iid, &priv)) return dummy_qi(self, iid, out);
    dummy_addref(self);
    *out = self;
    return G_S_OK;
}

// Minimal channel implementing IRpcChannelBuffer2 + IChannelProtocolBehavior
typedef struct ProtoChannelVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *Slot3)(void *);
    HRESULT (WINAPI *Slot4)(void *);
    BOOL    (WINAPI *UseFixedWireRep)(void *);
    HRESULT (WINAPI *Slot6)(void *);
    HRESULT (WINAPI *Slot7)(void *);
    HRESULT (WINAPI *GetProtocolVersion)(void *, DWORD *);
} ProtoChannelVtbl;

typedef struct ProtoChannel {
    const ProtoChannelVtbl *vtbl;
    LONG refs;
    BOOL support_proto_behavior;
    void *revoke_on_release;
} ProtoChannel;

static HRESULT WINAPI proto_qi(void *self, const GUID *riid, void **ppv) {
    ProtoChannel *c = (ProtoChannel *)self;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IRpcChannelBuffer2) ||
        (c->support_proto_behavior && guid_eq(riid, &G_IID_IChannelProtocolBehavior))) {
        InterlockedIncrement(&c->refs);
        *ppv = c;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static ULONG WINAPI proto_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((ProtoChannel *)self)->refs);
}
static ULONG WINAPI proto_release(void *self) {
    ProtoChannel *c = (ProtoChannel *)self;
    if (c->revoke_on_release) {
        DWORD previous;
        if (VirtualProtect(c->revoke_on_release, 0x4000, PAGE_READONLY, &previous))
            c->revoke_on_release = NULL;
    }
    return (ULONG)InterlockedDecrement(&c->refs);
}
static HRESULT WINAPI proto_stub(void *self) {
    (void)self;
    return G_E_NOTIMPL;
}
static BOOL WINAPI proto_use_fixed(void *self) {
    (void)self;
    return TRUE;
}
static HRESULT WINAPI proto_get_version(void *self, DWORD *ver) {
    (void)self;
    *ver = 0x00070005u; // DCOM 5.7
    return G_S_OK;
}
static const ProtoChannelVtbl g_proto_vtbl = {
    proto_qi, proto_addref, proto_release,
    proto_stub, proto_stub, proto_use_fixed,
    proto_stub, proto_stub, proto_get_version
};

// ===========================================================================
// Helper objects for InternalCMLSendReceive tests
// ===========================================================================

typedef struct CmlChannelVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    void      *slots[13]; // slots 3..15
    HRESULT (WINAPI *SendReceive2)(void *, void *, ULONG *); // slot 16 (+0x80)
} CmlChannelVtbl;

typedef struct CmlChannel {
    const CmlChannelVtbl *vtbl;
    LONG refs;
    LONG calls;
    LONG fail_count;
    HRESULT fail_hr;
    ULONG ok_status;
} CmlChannel;

static HRESULT WINAPI cml_chnl_qi(void *self, const GUID *riid, void **ppv) {
    CmlChannel *c = (CmlChannel *)self;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&c->refs);
        *ppv = c;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static ULONG WINAPI cml_chnl_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CmlChannel *)self)->refs);
}
static ULONG WINAPI cml_chnl_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CmlChannel *)self)->refs);
}
static HRESULT WINAPI cml_chnl_sr2(void *self, void *pMsg, ULONG *pulStatus) {
    CmlChannel *c = (CmlChannel *)self;
    LONG n = InterlockedIncrement(&c->calls) - 1;
    (void)pMsg;
    if (n < c->fail_count) {
        *pulStatus = 0xBEEFu;
        return c->fail_hr;
    }
    *pulStatus = c->ok_status;
    return G_S_OK;
}
static const CmlChannelVtbl g_cml_chnl_vtbl = {
    cml_chnl_qi, cml_chnl_addref, cml_chnl_release,
    { NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL },
    cml_chnl_sr2
};

typedef struct CmlFilterVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    DWORD (WINAPI *HandleInComingCall)(void *, DWORD, HANDLE, DWORD, void *);
    DWORD (WINAPI *RetryRejectedCall)(void *, HANDLE, DWORD, DWORD);
    DWORD (WINAPI *MessagePending)(void *, HANDLE, DWORD, DWORD);
} CmlFilterVtbl;

typedef struct CmlFilter {
    const CmlFilterVtbl *vtbl;
    LONG refs;
    LONG retry_calls;
    DWORD last_reject_type;
    DWORD retry_action;
    HWND post_hwnd;
    BOOL post_quit_once;
} CmlFilter;

static HRESULT WINAPI cml_flt_qi(void *self, const GUID *riid, void **ppv) {
    CmlFilter *f = (CmlFilter *)self;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&f->refs);
        *ppv = f;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static ULONG WINAPI cml_flt_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CmlFilter *)self)->refs);
}
static ULONG WINAPI cml_flt_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CmlFilter *)self)->refs);
}
static DWORD WINAPI cml_flt_incoming(void *s, DWORD a, HANDLE b, DWORD c, void *d) {
    (void)s; (void)a; (void)b; (void)c; (void)d;
    return 0;
}
static DWORD WINAPI cml_flt_retry(void *self, HANDLE htask, DWORD tick, DWORD reject_type) {
    CmlFilter *f = (CmlFilter *)self;
    (void)htask; (void)tick;
    InterlockedIncrement(&f->retry_calls);
    f->last_reject_type = reject_type;
    if (f->post_hwnd != NULL) {
        PostMessageW(f->post_hwnd, G_MSG_PUMP_PING, 0x485u, 0);
        f->post_hwnd = NULL;
    }
    if (f->post_quit_once) {
        PostQuitMessage(0x42);
        f->post_quit_once = FALSE;
    }
    return f->retry_action;
}
static DWORD WINAPI cml_flt_pending(void *s, HANDLE a, DWORD b, DWORD c) {
    (void)s; (void)a; (void)b; (void)c;
    return 2;
}
static const CmlFilterVtbl g_cml_flt_vtbl = {
    cml_flt_qi, cml_flt_addref, cml_flt_release,
    cml_flt_incoming, cml_flt_retry, cml_flt_pending
};

static volatile LONG g_ping_seen = 0;
static LRESULT CALLBACK ping_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_MSG_PUMP_PING && wp == 0x485u) {
        InterlockedIncrement(&g_ping_seen);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

// ===========================================================================
// Helper objects for InternalDoATClassCreate tests
// ===========================================================================

static fn_CoGetApartmentType g_pCoGetApartmentType = NULL;
static fn_CoCreateFreeThreadedMarshaler g_pCoCreateFTM = NULL;
static fn_InternalCallerIsAppContainer g_pInternalCallerIsAppContainer = NULL;
static void *g_ro_page = NULL;

static volatile DWORD g_at_create_tid = 0;
static volatile LONG  g_at_create_apt = -1;
static volatile DWORD g_at_lock_tid = 0;
static volatile LONG  g_at_lock_count = 0;
static volatile DWORD g_at_inst_tid = 0;
static volatile DWORD g_at_release_tid = 0;
static volatile LONG  g_at_create_ac_ok = 0;
static volatile LONG  g_at_lock_ac_ok = 0;
static volatile LONG  g_at_inst_ac_ok = 0;
static volatile DWORD g_at_ftm_lock_tid = 0;
static volatile LONG  g_at_ftm_lock_ac_ok = 0;
static volatile DWORD g_at_ftm_inst_tid = 0;
static volatile LONG  g_at_ftm_inst_ac_ok = 0;

static BOOL check_app_container_outside(void) {
    if (!g_pInternalCallerIsAppContainer) return FALSE;
    BOOL val = (BOOL)0x5A5A5A5A;
    if (g_pInternalCallerIsAppContainer(&val) != G_RPC_E_CALL_COMPLETE || val != (BOOL)0x5A5A5A5A) {
        return FALSE;
    }
    uint8_t buf[sizeof(BOOL) + 4];
    buf[0] = 0xA5u;
    memset(buf + 1, 0x5Au, sizeof(BOOL));
    buf[1 + sizeof(BOOL)] = 0xA5u;
    buf[2 + sizeof(BOOL)] = 0xA5u;
    buf[3 + sizeof(BOOL)] = 0xA5u;
    if (g_pInternalCallerIsAppContainer((BOOL *)(void *)(buf + 1)) != G_RPC_E_CALL_COMPLETE) {
        return FALSE;
    }
    BOOL uval = 0;
    memcpy(&uval, buf + 1, sizeof(uval));
    if (uval != (BOOL)0x5A5A5A5A || buf[0] != 0xA5u ||
        buf[1 + sizeof(BOOL)] != 0xA5u || buf[2 + sizeof(BOOL)] != 0xA5u ||
        buf[3 + sizeof(BOOL)] != 0xA5u) {
        return FALSE;
    }
    return TRUE;
}

static BOOL check_app_container_hosted(void) {
    if (!g_pInternalCallerIsAppContainer) return FALSE;
    BOOL val = (BOOL)0x5A5A5A5A;
    if (g_pInternalCallerIsAppContainer(&val) != G_S_OK || val != FALSE) {
        return FALSE;
    }
    uint8_t buf[sizeof(BOOL) + 4];
    buf[0] = 0xA5u;
    memset(buf + 1, 0x5Au, sizeof(BOOL));
    buf[1 + sizeof(BOOL)] = 0xA5u;
    buf[2 + sizeof(BOOL)] = 0xA5u;
    buf[3 + sizeof(BOOL)] = 0xA5u;
    if (g_pInternalCallerIsAppContainer((BOOL *)(void *)(buf + 1)) != G_S_OK) {
        return FALSE;
    }
    BOOL uval = (BOOL)0x5A5A5A5A;
    memcpy(&uval, buf + 1, sizeof(uval));
    if (uval != FALSE || buf[0] != 0xA5u ||
        buf[1 + sizeof(BOOL)] != 0xA5u || buf[2 + sizeof(BOOL)] != 0xA5u ||
        buf[3 + sizeof(BOOL)] != 0xA5u) {
        return FALSE;
    }
    if (g_pInternalCallerIsAppContainer(NULL) != G_E_POINTER) {
        return FALSE;
    }
    if (g_ro_page != NULL && g_pInternalCallerIsAppContainer((BOOL *)g_ro_page) != G_E_POINTER) {
        return FALSE;
    }
    return TRUE;
}

typedef struct GuestAtFactory {
    const G_IClassFactoryVtbl *vtbl;
    LONG refs;
    void *ftm;
} GuestAtFactory;

static HRESULT WINAPI guest_cf_qi(void *self, const GUID *riid, void **ppv) {
    GuestAtFactory *f = (GuestAtFactory *)self;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IClassFactory)) {
        InterlockedIncrement(&f->refs);
        *ppv = f;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_IMarshal) && f->ftm != NULL) {
        return (*(const G_IUnknownVtbl *const *)f->ftm)->QueryInterface(f->ftm, riid, ppv);
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}
static ULONG WINAPI guest_cf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestAtFactory *)self)->refs);
}
static ULONG WINAPI guest_cf_release(void *self) {
    GuestAtFactory *f = (GuestAtFactory *)self;
    LONG r = InterlockedDecrement(&f->refs);
    if (r == 0) {
        g_at_release_tid = GetCurrentThreadId();
        if (f->ftm != NULL) {
            (*(const G_IUnknownVtbl *const *)f->ftm)->Release(f->ftm);
            f->ftm = NULL;
        }
        HeapFree(GetProcessHeap(), 0, f);
    }
    return (ULONG)r;
}
static HRESULT WINAPI guest_cf_create(void *self, void *outer, const GUID *riid, void **ppv) {
    GuestAtFactory *f = (GuestAtFactory *)self;
    if (f->ftm != NULL) {
        g_at_ftm_inst_tid = GetCurrentThreadId();
        g_at_ftm_inst_ac_ok = check_app_container_outside() ? 1 : -1;
    } else {
        g_at_inst_tid = GetCurrentThreadId();
        g_at_inst_ac_ok = check_app_container_hosted() ? 1 : -1;
    }
    if (outer != NULL) {
        *ppv = NULL;
        return G_CLASS_E_NOAGGREGATION;
    }
    if (!guid_eq(riid, &G_IID_IUnknown) && !guid_eq(riid, &G_IID_IClassFactory)) {
        *ppv = NULL;
        return G_E_NOINTERFACE;
    }
    GuestAtFactory *obj = (GuestAtFactory *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(GuestAtFactory));
    if (!obj) {
        *ppv = NULL;
        return (HRESULT)0x8007000EL;
    }
    obj->vtbl = f->vtbl;
    obj->refs = 1;
    *ppv = obj;
    return G_S_OK;
}
static HRESULT WINAPI guest_cf_lock(void *self, BOOL lock) {
    GuestAtFactory *f = (GuestAtFactory *)self;
    if (f->ftm != NULL) {
        g_at_ftm_lock_tid = GetCurrentThreadId();
        g_at_ftm_lock_ac_ok = check_app_container_outside() ? 1 : -1;
        return G_S_OK;
    }
    g_at_lock_tid = GetCurrentThreadId();
    if (lock) InterlockedIncrement(&g_at_lock_count);
    g_at_lock_ac_ok = check_app_container_hosted() ? 1 : -1;
    return G_S_OK;
}
static const G_IClassFactoryVtbl g_guest_cf_vtbl = {
    guest_cf_qi, guest_cf_addref, guest_cf_release, guest_cf_create, guest_cf_lock
};

static HRESULT WINAPI guest_dll_get_class_object(const GUID *rclsid, const GUID *riid, void **ppv) {
    int apt = -1, qual = -1;
    g_at_create_tid = GetCurrentThreadId();
    if (g_pCoGetApartmentType && g_pCoGetApartmentType(&apt, &qual) == G_S_OK) {
        g_at_create_apt = apt;
    }
    g_at_create_ac_ok = check_app_container_hosted() ? 1 : -1;
    if (!guid_eq(rclsid, &G_CLSID_GuestStaFactory) && !guid_eq(rclsid, &G_CLSID_GuestFtmFactory)) {
        *ppv = NULL;
        return G_CLASS_E_CLASSNOTAVAIL;
    }
    GuestAtFactory *f = (GuestAtFactory *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(GuestAtFactory));
    if (!f) {
        *ppv = NULL;
        return (HRESULT)0x8007000EL;
    }
    f->vtbl = &g_guest_cf_vtbl;
    f->refs = 1;
    if (guid_eq(rclsid, &G_CLSID_GuestFtmFactory) && g_pCoCreateFTM) {
        if (g_pCoCreateFTM(f, &f->ftm) != G_S_OK) {
            guest_cf_release(f);
            *ppv = NULL;
            return G_E_FAIL;
        }
    }
    HRESULT hr = guest_cf_qi(f, riid, ppv);
    guest_cf_release(f);
    return hr;
}

typedef struct MtaTestCtx {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    fn_InternalCMLSendReceive pInternalCMLSendReceive;
    fn_InternalDoATClassCreate pInternalDoATClassCreate;
    fn_PFNGETCLASSOBJECT pOle32GetCO;
    fn_PFNGETCLASSOBJECT pRpcGetCO;
    DWORD mta_tid;
    DWORD host_tid;
    BOOL ok;
} MtaTestCtx;

static DWORD WINAPI mta_worker_proc(LPVOID param) {
    MtaTestCtx *ctx = (MtaTestCtx *)param;
    ctx->mta_tid = GetCurrentThreadId();
    ctx->ok = FALSE;

    // 1. Uninitialized thread -> InternalDoATClassCreate returns CO_E_DLLNOTFOUND
    //    and InternalCMLSendReceive returns CO_E_NOTINITIALIZED.
    if (!check_app_container_outside()) {
        return 101;
    }
    void *out = (void *)0x1234;
    if (ctx->pInternalDoATClassCreate((const void *)guest_dll_get_class_object,
                                      &G_CLSID_GuestStaFactory, &G_IID_IClassFactory, &out)
        != G_CO_E_DLLNOTFOUND || out != NULL) {
        return 1;
    }
    uint8_t msg[80];
    ULONG status = 0;
    CmlChannel chnl = { &g_cml_chnl_vtbl, 1, 0, 0, G_S_OK, 1 };
    memset(msg, 0, sizeof(msg));
    if (ctx->pInternalCMLSendReceive(QS_ALLINPUT, msg, &status, &chnl) != G_CO_E_NOTINITIALIZED) {
        return 2;
    }

    // Enter MTA.
    if (ctx->pCoInitializeEx(NULL, G_COINIT_MTA) != G_S_OK) return 3;
    if (!check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 102;
    }

    // InternalCMLSendReceive on MTA -> RPC_E_WRONG_THREAD.
    if (ctx->pInternalCMLSendReceive(QS_ALLINPUT, msg, &status, &chnl) != G_RPC_E_WRONG_THREAD) {
        ctx->pCoUninitialize();
        return 4;
    }

    // 2. Guest STA-bound IClassFactory via InternalDoATClassCreate from MTA.
    g_at_create_tid = 0;
    g_at_create_apt = -1;
    g_at_lock_tid = 0;
    g_at_lock_count = 0;
    g_at_inst_tid = 0;
    g_at_release_tid = 0;
    g_at_create_ac_ok = 0;
    g_at_lock_ac_ok = 0;
    g_at_inst_ac_ok = 0;

    void *cf = NULL;
    if (ctx->pInternalDoATClassCreate((const void *)guest_dll_get_class_object,
                                      &G_CLSID_GuestStaFactory, &G_IID_IClassFactory, &cf) != G_S_OK || !cf) {
        ctx->pCoUninitialize();
        return 5;
    }
    if (g_at_create_ac_ok != 1 || !check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 103;
    }
    DWORD host_tid = g_at_create_tid;
    if (host_tid == 0 || host_tid == ctx->mta_tid ||
        (g_at_create_apt != G_APTTYPE_STA && g_at_create_apt != G_APTTYPE_MAINSTA)) {
        ctx->pCoUninitialize();
        return 6;
    }
    ctx->host_tid = host_tid;

    // ProcessView hardening: guest HeapFree must not destroy the proxy shell.
    (void)HeapFree(GetProcessHeap(), 0, cf);

    const G_IClassFactoryVtbl *cfv = *(const G_IClassFactoryVtbl *const *)cf;
    if (cfv->LockServer(cf, TRUE) != G_S_OK || g_at_lock_tid != host_tid || g_at_lock_count != 1) {
        ctx->pCoUninitialize();
        return 7;
    }
    if (g_at_lock_ac_ok != 1 || !check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 104;
    }

    // Aggregation across apartment proxy rejected with CLASS_E_NOAGGREGATION.
    void *inst = (void *)1;
    if (cfv->CreateInstance(cf, cf, &G_IID_IUnknown, &inst) != G_CLASS_E_NOAGGREGATION || inst != NULL) {
        ctx->pCoUninitialize();
        return 8;
    }

    // CreateInstance dispatches on the same gATHost STA thread.
    if (cfv->CreateInstance(cf, NULL, &G_IID_IUnknown, &inst) != G_S_OK || !inst || g_at_inst_tid != host_tid) {
        ctx->pCoUninitialize();
        return 9;
    }
    if (g_at_inst_ac_ok != 1 || !check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 105;
    }
    if ((*(const G_IUnknownVtbl *const *)inst)->Release(inst) != 0) {
        ctx->pCoUninitialize();
        return 10;
    }
    if (cfv->Release(cf) != 0 || g_at_release_tid != host_tid) {
        ctx->pCoUninitialize();
        return 11;
    }
    if (!check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 106;
    }

    // 3. FTM-aggregated guest factory marshals cleanly across apartments and reuses same host_tid.
    g_at_create_tid = 0;
    g_at_create_ac_ok = 0;
    void *ftm_cf = NULL;
    if (ctx->pInternalDoATClassCreate((const void *)guest_dll_get_class_object,
                                      &G_CLSID_GuestFtmFactory, &G_IID_IClassFactory, &ftm_cf) != G_S_OK || !ftm_cf) {
        ctx->pCoUninitialize();
        return 12;
    }
    if (g_at_create_tid != host_tid) {
        ctx->pCoUninitialize();
        return 13;
    }
    if (g_at_create_ac_ok != 1 || !check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 107;
    }
    // Direct caller-side calls on FTM object run outside cross-apartment transport.
    g_at_ftm_lock_tid = 0;
    g_at_ftm_lock_ac_ok = 0;
    g_at_ftm_inst_tid = 0;
    g_at_ftm_inst_ac_ok = 0;
    const G_IClassFactoryVtbl *ftmv = *(const G_IClassFactoryVtbl *const *)ftm_cf;
    if (ftmv->LockServer(ftm_cf, TRUE) != G_S_OK ||
        g_at_ftm_lock_tid != ctx->mta_tid || g_at_ftm_lock_ac_ok != 1 ||
        !check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 108;
    }
    void *ftm_inst = NULL;
    if (ftmv->CreateInstance(ftm_cf, NULL, &G_IID_IUnknown, &ftm_inst) != G_S_OK || !ftm_inst ||
        g_at_ftm_inst_tid != ctx->mta_tid || g_at_ftm_inst_ac_ok != 1 ||
        !check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 109;
    }
    if ((*(const G_IUnknownVtbl *const *)ftm_inst)->Release(ftm_inst) != 0) {
        ctx->pCoUninitialize();
        return 110;
    }
    if ((*(const G_IUnknownVtbl *const *)ftm_cf)->Release(ftm_cf) != 0) {
        ctx->pCoUninitialize();
        return 14;
    }
    if (!check_app_container_outside()) {
        ctx->pCoUninitialize();
        return 111;
    }

    // 4. Unknown CLSID propagates CLASS_E_CLASSNOTAVAILABLE.
    void *bad = (void *)1;
    if (ctx->pInternalDoATClassCreate((const void *)guest_dll_get_class_object,
                                      &G_CLSID_Unknown, &G_IID_IClassFactory, &bad) != G_CLASS_E_CLASSNOTAVAIL || bad != NULL) {
        ctx->pCoUninitialize();
        return 15;
    }

    // 5. Real existing built-in producer: ole32!Ole32DllGetClassObject (CLSID_StdGlobalInterfaceTable).
    if (ctx->pOle32GetCO) {
        void *git_cf = NULL;
        if (ctx->pInternalDoATClassCreate((const void *)ctx->pOle32GetCO,
                                          &G_CLSID_StdGlobalInterfaceTable, &G_IID_IClassFactory, &git_cf) != G_S_OK || !git_cf) {
            ctx->pCoUninitialize();
            return 16;
        }
        void *git_unk = NULL;
        const G_IClassFactoryVtbl *gv = *(const G_IClassFactoryVtbl *const *)git_cf;
        if (gv->CreateInstance(git_cf, NULL, &G_IID_IUnknown, &git_unk) != G_S_OK || !git_unk) {
            ctx->pCoUninitialize();
            return 17;
        }
        (*(const G_IUnknownVtbl *const *)git_unk)->Release(git_unk);
        gv->Release(git_cf);
    }

    // 6. Real NDR table producer: fwd->RpcDllGetClassObject (CLSID_TypeFactory).
    if (ctx->pRpcGetCO) {
        void *tf_cf = NULL;
        if (ctx->pInternalDoATClassCreate((const void *)ctx->pRpcGetCO,
                                          &G_CLSID_TypeFactory, &G_IID_IClassFactory, &tf_cf) != G_S_OK || !tf_cf) {
            ctx->pCoUninitialize();
            return 18;
        }
        (*(const G_IUnknownVtbl *const *)tf_cf)->Release(tf_cf);
    }

    ctx->pCoUninitialize();
    ctx->ok = TRUE;
    return 0;
}

int main(void) {
    HMODULE combase = LoadLibraryA("combase.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(combase != NULL && ole32 != NULL);

    GET(combase, fn_NdrOleInitializeExtension, NdrOleInitializeExtension);
    GET(combase, fn_InternalCMLSendReceive, InternalCMLSendReceive);
    GET(combase, fn_InternalDoATClassCreate, InternalDoATClassCreate);
    GET(combase, fn_InternalCallerIsAppContainer, InternalCallerIsAppContainer);
    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoGetApartmentType, CoGetApartmentType);
    GET(combase, fn_CoRegisterMessageFilter, CoRegisterMessageFilter);
    GET(combase, fn_CoCreateFreeThreadedMarshaler, CoCreateFreeThreadedMarshaler);
    g_pCoGetApartmentType = pCoGetApartmentType;
    g_pCoCreateFTM = pCoCreateFreeThreadedMarshaler;
    g_pInternalCallerIsAppContainer = pInternalCallerIsAppContainer;

    fn_PFNGETCLASSOBJECT pOle32GetCO =
        (fn_PFNGETCLASSOBJECT)(void *)GetProcAddress(ole32, "Ole32DllGetClassObject");

    // Read-only guard page for negative pointer checks.
    void *ro_page = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);
    g_ro_page = ro_page;

    // InternalCallerIsAppContainer outside transport returns RPC_E_CALL_COMPLETE
    // without modifying output (uninitialized thread).
    CHECK(check_app_container_outside());

    // -----------------------------------------------------------------------
    // 1. NdrOleInitializeExtension (validation, unaligned out, 31/40 tables)
    // -----------------------------------------------------------------------
    const void *const *ext_tbl = NULL;
    const void *const *fwd_tbl = NULL;
    CHECK(pNdrOleInitializeExtension(NULL, (const void **)&fwd_tbl) == G_E_POINTER);
    CHECK(pNdrOleInitializeExtension((const void **)&ext_tbl, NULL) == G_E_POINTER);
    CHECK(pNdrOleInitializeExtension((const void **)ro_page, (const void **)&fwd_tbl) == G_E_POINTER);
    CHECK(pNdrOleInitializeExtension((const void **)&ext_tbl, (const void **)ro_page) == G_E_POINTER);

    // Unaligned stack output buffers succeed.
    uint8_t unaligned_ptrs[32];
    memset(unaligned_ptrs, 0, sizeof(unaligned_ptrs));
    CHECK(pNdrOleInitializeExtension((const void **)(unaligned_ptrs + 1),
                                     (const void **)(unaligned_ptrs + 8)) == G_E_INVALIDARG);
    for (size_t i = 0; i < sizeof(unaligned_ptrs); ++i) CHECK(unaligned_ptrs[i] == 0);
    CHECK(pNdrOleInitializeExtension((const void **)(unaligned_ptrs + 1),
                                     (const void **)(unaligned_ptrs + 11)) == G_S_OK);
    memcpy(&ext_tbl, unaligned_ptrs + 1, sizeof(ext_tbl));
    memcpy(&fwd_tbl, unaligned_ptrs + 11, sizeof(fwd_tbl));
    CHECK(ext_tbl != NULL && fwd_tbl != NULL);

    const void *const *ext_tbl2 = NULL;
    const void *const *fwd_tbl2 = NULL;
    CHECK(pNdrOleInitializeExtension((const void **)&ext_tbl2, (const void **)&fwd_tbl2) == G_S_OK);
    CHECK(ext_tbl == ext_tbl2 && fwd_tbl == fwd_tbl2);
    CHECK(pNdrOleInitializeExtension((const void **)ext_tbl, (const void **)&fwd_tbl2) == G_E_POINTER);
    CHECK(pNdrOleInitializeExtension((const void **)&ext_tbl2, (const void **)fwd_tbl) == G_E_POINTER);

    for (size_t i = 0; i < 31; i++) CHECK(ext_tbl[i] != NULL);
    for (size_t i = 0; i < 40; i++) CHECK(fwd_tbl[i] != NULL);

    // Call real _NDR_FWD_ROUTINES entries:
    // [28] NdrpOleAllocate / [29] NdrpOleFree
    void *(WINAPI *pNdrAlloc)(size_t) = (void *(WINAPI *)(size_t))fwd_tbl[28];
    void  (WINAPI *pNdrFree)(void *)  = (void (WINAPI *)(void *))fwd_tbl[29];
    void *mem = pNdrAlloc(128);
    CHECK(mem != NULL);
    memset(mem, 0xA5, 128);
    pNdrFree(mem);

    // [36] NdrpGetTypeGenCookie / [35] NdrpGetTypeFormatString / [37..38] Release
    HRESULT (WINAPI *pGetCookie)(void **) = (HRESULT (WINAPI *)(void **))fwd_tbl[36];
    HRESULT (WINAPI *pGetFmt)(void *, const unsigned char **, USHORT *) =
        (HRESULT (WINAPI *)(void *, const unsigned char **, USHORT *))fwd_tbl[35];
    HRESULT (WINAPI *pRelFmt)(const unsigned char *) =
        (HRESULT (WINAPI *)(const unsigned char *))fwd_tbl[37];
    HRESULT (WINAPI *pRelCookie)(void *) = (HRESULT (WINAPI *)(void *))fwd_tbl[38];
    void *cookie = NULL;
    const unsigned char *fmt_str = NULL;
    USHORT fmt_len = 0;
    CHECK(pGetCookie(&cookie) == G_S_OK && cookie != NULL);
    CHECK(pGetFmt(cookie, &fmt_str, &fmt_len) == G_S_OK && fmt_str != NULL);
    CHECK(pRelFmt(fmt_str) == G_S_OK);
    CHECK(pRelCookie(cookie) == G_S_OK);

    // [11] RpcDllGetClassObject (CLSID_TypeFactory)
    fn_PFNGETCLASSOBJECT pRpcGetCO = (fn_PFNGETCLASSOBJECT)fwd_tbl[11];
    void *tf_cf = NULL;
    CHECK(pRpcGetCO(&G_CLSID_Unknown, &G_IID_IClassFactory, &tf_cf) == G_CLASS_E_CLASSNOTAVAIL && !tf_cf);
    CHECK(pRpcGetCO(&G_CLSID_TypeFactory, &G_IID_IClassFactory, &tf_cf) == G_S_OK && tf_cf != NULL);
    // The factory header belongs to COM, not the guest heap.
    (void)HeapFree(GetProcessHeap(), 0, tf_cf);
    void *tf_itf = NULL;
    const G_IClassFactoryVtbl *tf_cfv = *(const G_IClassFactoryVtbl *const *)tf_cf;
    CHECK(tf_cfv->CreateInstance(tf_cf, tf_cf, &G_IID_ITypeFactory, &tf_itf) == G_CLASS_E_NOAGGREGATION);
    // 22621 0x238c00 creates CTypeMarshal, not another factory.
    CHECK(tf_cfv->CreateInstance(tf_cf, NULL, &G_IID_ITypeFactory, &tf_itf) == G_E_NOINTERFACE && !tf_itf);
    CHECK((*(const G_IUnknownVtbl *const *)tf_cf)->QueryInterface(tf_cf, &G_IID_ITypeFactory, &tf_itf) == G_S_OK && tf_itf);
    void *tf_unk = NULL;
    CHECK((*(const G_IUnknownVtbl *const *)tf_itf)->QueryInterface(tf_itf, &G_IID_IUnknown, &tf_unk) == G_S_OK);
    CHECK(tf_unk == tf_itf && tf_unk != tf_cf);
    CHECK(tf_cfv->QueryInterface(tf_cf, &G_IID_IUnknown, (void **)tf_itf) == G_E_POINTER);
    CHECK((*(const G_IUnknownVtbl *const *)tf_unk)->Release(tf_unk) == 2);
    CHECK((*(const G_IUnknownVtbl *const *)tf_itf)->Release(tf_itf) == 1);
    CHECK(tf_cfv->Release(tf_cf) == 0);

    // [27] NdrGetBaseInterfaceFromStub on NULL -> S_FALSE
    HRESULT (WINAPI *pGetBase)(void *, void **, GUID *) =
        (HRESULT (WINAPI *)(void *, void **, GUID *))fwd_tbl[27];
    void *base_stub = (void *)1;
    GUID base_iid;
    memset(&base_iid, 0, sizeof(base_iid));
    CHECK(pGetBase(NULL, &base_stub, &base_iid) == G_S_FALSE && base_stub == NULL);

    // Call real _NDROLE_EXTENSION_ROUTINES_TABLE entries:
    // [0] NdrExtGetCallMethod, [1] NdrExtGetServerObject
    void  (WINAPI *pGetCallMethod)(void *, const void **, const void **) =
        (void (WINAPI *)(void *, const void **, const void **))ext_tbl[0];
    void *(WINAPI *pGetServerObj)(void *) = (void *(WINAPI *)(void *))ext_tbl[1];
    DummyComObj dummy = { &g_dummy_vtbl, 2, 0 };
    struct {
        const GUID *piid;
        const void *pServerInfo;
        ULONG count;
        const void *pDispatch;
        G_IUnknownVtbl vtbl;
    } fake_stub_vtbl;
    uintptr_t dummy_server_info[8] = { 0 };
    fake_stub_vtbl.piid = &G_IID_IUnknown;
    fake_stub_vtbl.pServerInfo = dummy_server_info;
    fake_stub_vtbl.count = 3;
    fake_stub_vtbl.pDispatch = NULL;
    fake_stub_vtbl.vtbl = g_dummy_vtbl;
    struct {
        const void *lpVtbl;
        LONG ref_cnt;
        LONG pad;
        void *pvServerObject;
        uint8_t private_fields[32];
        const void *cached_header;
    } fake_stub = {0};
    fake_stub.cached_header = &fake_stub_vtbl;
    CHECK((const uint8_t *)&fake_stub.cached_header - (const uint8_t *)&fake_stub == 0x38);
    fake_stub.lpVtbl = &fake_stub_vtbl.vtbl;
    CHECK((const uint8_t *)fake_stub.lpVtbl - (const uint8_t *)&fake_stub_vtbl == 32);
    fake_stub.ref_cnt = 1;
    fake_stub.pad = 0;
    fake_stub.pvServerObject = &dummy;
    CHECK(pGetServerObj(&fake_stub) == &dummy);
    const void *got_sinfo = NULL;
    const void *got_vfn = NULL;
    pGetCallMethod(&fake_stub, &got_sinfo, &got_vfn);
    CHECK(got_sinfo == dummy_server_info && got_vfn == &g_dummy_vtbl);

    // Forward slot 18 attaches the negotiated syntax only to private stubs
    // with multi-syntax metadata. Use an unaligned RPC_SERVER_INTERFACE.
    HRESULT (WINAPI *pServerIf)(void *, void *) = (HRESULT (WINAPI *)(void *, void *))fwd_tbl[18];
    DWORD desc[0x98 / 4] = {0};
    const DWORD syntax[5] = {0x8a885d04, 0x11c91ceb, 0x0008e89f, 0x6048102b, 2};
    desc[0x4c / 4] = 0x60000;
    desc[0x58 / 4] = 0x6000142;
    desc[0x78 / 4] = 1u << 25;
    dummy_server_info[0] = (uintptr_t)desc;
    dummy_server_info[5] = (uintptr_t)syntax;
    uint8_t server_buf[0x61] = {0};
    uint8_t *server = server_buf + 1;
    server[0x58] = 8;
    CHECK(pServerIf(&fake_stub, server) == G_S_OK && server[0x18] == 0);
    fake_stub_vtbl.vtbl.QueryInterface = private_stub_qi;
    fake_stub.cached_header = NULL;
    CHECK(pServerIf(&fake_stub, server) == G_E_POINTER && fake_stub.ref_cnt == 1);
    fake_stub.cached_header = &fake_stub_vtbl;
    CHECK(pServerIf(&fake_stub, server) == G_S_OK && fake_stub.ref_cnt == 1);
    CHECK(memcmp(server + 0x18, syntax, sizeof(syntax)) == 0);
    CHECK(memcmp(server + 0x50, &got_sinfo, sizeof(got_sinfo)) == 0);
    CHECK(server[0x58] == 8 && server[0x5b] == 2);

    // [8] NdrExtFreeInterfacePointer
    void (WINAPI *pFreeIface)(void *) = (void (WINAPI *)(void *))ext_tbl[8];
    pFreeIface(&dummy);
    CHECK(dummy.refs == 1 && dummy.releases_seen == 1);

    // [16] NdrExtGetComProtocolVersion & [23] ChannelUseFixedWireRep...
    HRESULT (WINAPI *pGetProtoVer)(void *, DWORD *) =
        (HRESULT (WINAPI *)(void *, DWORD *))ext_tbl[16];
    BOOL (WINAPI *pUseFixed)(void *) = (BOOL (WINAPI *)(void *))ext_tbl[23];
    uint8_t stub_msg[0x170];
    memset(stub_msg, 0, sizeof(stub_msg));
    DWORD ver = 0;
    CHECK(pGetProtoVer(stub_msg, &ver) == G_E_FAIL);
    CHECK(pUseFixed(stub_msg) == FALSE);

    ProtoChannel pch = { &g_proto_vtbl, 1, TRUE, NULL };
    void *pch_ptr = &pch;
    memcpy(stub_msg + 0xE0, &pch_ptr, sizeof(pch_ptr));
    CHECK(pGetProtoVer(stub_msg, &ver) == G_S_OK && ver == 0x00070005u);
    CHECK(pUseFixed(stub_msg) == TRUE);
    pch.support_proto_behavior = FALSE;
    CHECK(pUseFixed(stub_msg) == FALSE);
    DWORD *revoked = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(revoked != NULL);
    *revoked = 0x12345678u;
    pch.revoke_on_release = revoked;
    CHECK(pGetProtoVer(stub_msg, revoked) == G_E_POINTER);
    CHECK(pch.revoke_on_release == NULL && pch.refs == 1 && *revoked == 0x12345678u);
    CHECK(VirtualFree(revoked, 0, MEM_RELEASE));

    // -----------------------------------------------------------------------
    // 2. InternalDoATClassCreate + MTA checks on dedicated MTA worker thread
    // -----------------------------------------------------------------------
    MtaTestCtx mctx;
    memset(&mctx, 0, sizeof(mctx));
    mctx.pCoInitializeEx = pCoInitializeEx;
    mctx.pCoUninitialize = pCoUninitialize;
    mctx.pInternalCMLSendReceive = pInternalCMLSendReceive;
    mctx.pInternalDoATClassCreate = pInternalDoATClassCreate;
    mctx.pOle32GetCO = pOle32GetCO;
    mctx.pRpcGetCO = pRpcGetCO;
    HANDLE th = CreateThread(NULL, 0, mta_worker_proc, &mctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 15000) == WAIT_OBJECT_0);
    DWORD exit_code = 999;
    CHECK(GetExitCodeThread(th, &exit_code));
    if (exit_code != 0) printf("MTA worker failed at step %lu\n", (unsigned long)exit_code);
    CHECK(exit_code == 0 && mctx.ok);
    CloseHandle(th);

    // -----------------------------------------------------------------------
    // 3. InternalCMLSendReceive & InternalDoATClassCreate in Classic STA
    // -----------------------------------------------------------------------
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(check_app_container_outside());

    // Parameter validation on InternalDoATClassCreate
    void *out_ptr = (void *)1;
    CHECK(pInternalDoATClassCreate((const void *)guest_dll_get_class_object,
                                   &G_CLSID_GuestStaFactory, &G_IID_IClassFactory,
                                   (void **)ro_page) == G_E_POINTER);
    CHECK(pInternalDoATClassCreate(NULL, &G_CLSID_GuestStaFactory, &G_IID_IClassFactory,
                                   &out_ptr) == G_E_INVALIDARG && out_ptr == NULL);
    // Unaligned stack GUIDs and out pointer on STA thread.
    uint8_t unaligned_at[64];
    memset(unaligned_at, 0, sizeof(unaligned_at));
    memcpy(unaligned_at + 1, &G_CLSID_GuestStaFactory, sizeof(GUID));
    memcpy(unaligned_at + 19, &G_IID_IClassFactory, sizeof(GUID));
    g_at_create_ac_ok = 0;
    CHECK(pInternalDoATClassCreate((const void *)guest_dll_get_class_object,
                                   (const GUID *)(unaligned_at + 1),
                                   (const GUID *)(unaligned_at + 19),
                                   (void **)(unaligned_at + 37)) == G_S_OK);
    void *sta_cf = NULL;
    memcpy(&sta_cf, unaligned_at + 37, sizeof(sta_cf));
    // The MTA worker retired the last external apartment. The next COM
    // lifetime gets its own host, shared by subsequent calls in this STA.
    DWORD sta_host = g_at_create_tid;
    CHECK(sta_cf != NULL && sta_host && sta_host != mctx.host_tid && sta_host != GetCurrentThreadId());
    CHECK(g_at_create_ac_ok == 1);
    CHECK(check_app_container_outside());
    g_at_lock_tid = 0;
    g_at_lock_ac_ok = 0;
    g_at_inst_tid = 0;
    g_at_inst_ac_ok = 0;
    const G_IClassFactoryVtbl *sta_cfv = *(const G_IClassFactoryVtbl *const *)sta_cf;
    CHECK(sta_cfv->LockServer(sta_cf, FALSE) == G_S_OK);
    CHECK(g_at_lock_tid == sta_host && g_at_lock_ac_ok == 1);
    CHECK(check_app_container_outside());
    void *sta_inst = NULL;
    CHECK(sta_cfv->CreateInstance(sta_cf, NULL, &G_IID_IUnknown, &sta_inst) == G_S_OK && sta_inst != NULL);
    CHECK(g_at_inst_tid == sta_host && g_at_inst_ac_ok == 1);
    CHECK((*(const G_IUnknownVtbl *const *)sta_inst)->Release(sta_inst) == 0);
    CHECK(check_app_container_outside());
    CHECK((*(const G_IUnknownVtbl *const *)sta_cf)->Release(sta_cf) == 0);
    CHECK(check_app_container_outside());

    // Parameter validation on InternalCMLSendReceive
    uint8_t rpc_msg[80];
    memset(rpc_msg, 0, sizeof(rpc_msg));
    ULONG rpc_status = 0;
    CmlChannel chnl = { &g_cml_chnl_vtbl, 1, 0, 0, G_RPC_E_RETRYLATER, 0x485u };
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, NULL, &rpc_status, &chnl) == G_E_INVALIDARG);
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, NULL, &chnl) == G_E_INVALIDARG);
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, NULL) == G_E_INVALIDARG);
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, ro_page, &rpc_status, &chnl) == G_E_POINTER);
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, (ULONG *)ro_page, &chnl) == G_E_POINTER);

    // 3a. Immediate S_OK.
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
    CHECK(rpc_status == 0x485u && chnl.calls == 1);

    // 3b. Non-retry error returns directly.
    chnl.calls = 0;
    chnl.fail_count = 3;
    chnl.fail_hr = G_E_ACCESSDENIED;
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_E_ACCESSDENIED);
    CHECK(chnl.calls == 1);

    // 3c. No IMessageFilter + RPC_E_SERVERCALL_RETRYLATER -> RPC_E_CALL_REJECTED.
    chnl.calls = 0;
    chnl.fail_count = 2;
    chnl.fail_hr = G_RPC_E_RETRYLATER;
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_RPC_E_CALL_REJECTED);
    CHECK(chnl.calls == 1);

    // 3d. No IMessageFilter + 0x8001FFFF -> bounded auto-retry succeeds on attempt 2.
    chnl.calls = 0;
    chnl.fail_count = 1;
    chnl.fail_hr = G_RPC_E_UNEXPECTED;
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
    CHECK(chnl.calls == 2 && rpc_status == 0x485u);

    // 3e. Registered IMessageFilter immediate retry (action = 0) succeeds on attempt 3.
    CmlFilter flt = { &g_cml_flt_vtbl, 1, 0, 0, 0u, NULL, FALSE };
    CHECK(pCoRegisterMessageFilter(&flt, NULL) == G_S_OK);
    chnl.calls = 0;
    chnl.fail_count = 2;
    chnl.fail_hr = G_RPC_E_RETRYLATER;
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
    CHECK(chnl.calls == 3 && flt.retry_calls == 2 && flt.last_reject_type == 2u && rpc_status == 0x485u);

    // 3f. Registered IMessageFilter delayed retry (action = 105 >= 100) pumps posted window
    //     message AND defers + re-posts WM_QUIT!
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = ping_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroExt485PingWnd";
    RegisterClassW(&wc);
    HWND hwnd = CreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 1, 1,
                                NULL, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);
    g_ping_seen = 0;
    flt.retry_calls = 0;
    flt.retry_action = 105u;
    flt.post_hwnd = hwnd;
    flt.post_quit_once = TRUE;
    chnl.calls = 0;
    chnl.fail_count = 1;
    chnl.fail_hr = G_RPC_E_RETRYLATER;
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
    CHECK(chnl.calls == 2 && flt.retry_calls == 1 && g_ping_seen == 1);
    MSG qmsg;
    memset(&qmsg, 0, sizeof(qmsg));
    CHECK(PeekMessageW(&qmsg, NULL, WM_QUIT, WM_QUIT, PM_REMOVE) != FALSE);
    CHECK(qmsg.message == WM_QUIT && qmsg.wParam == 0x42u);
    DestroyWindow(hwnd);

    // 3g. Registered IMessageFilter cancel (action = -1) -> RPC_E_CALL_REJECTED.
    flt.retry_calls = 0;
    flt.retry_action = (DWORD)-1;
    chnl.calls = 0;
    chnl.fail_count = 5;
    chnl.fail_hr = G_RPC_E_RETRYLATER;
    CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_RPC_E_CALL_REJECTED);
    CHECK(chnl.calls == 1 && flt.retry_calls == 1);

    CHECK(pCoRegisterMessageFilter(NULL, NULL) == G_S_OK);
    pCoUninitialize();
    CHECK(check_app_container_outside());
    g_ro_page = NULL;
    VirtualFree(ro_page, 0, MEM_RELEASE);

    puts("PASS zero_ext485");
    return 0;
}
