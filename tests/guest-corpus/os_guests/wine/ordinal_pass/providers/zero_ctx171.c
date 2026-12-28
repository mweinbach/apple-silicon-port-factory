// Dynamic Win64 guest test for verified guest-local combase.dll COM+ object
// context producer (CLSID_ObjectContext) and context/service-domain exports
// replacing Wine 12 stubs in db/wine12_exports.tsv:
//   - CoCreateObjectInContext (Win10 #183 RVA 0x15c790; Win11 #262 RVA 0x1a6080)
//   - CoPushServiceDomain     (Win10 #232 RVA 0x164f20; Win11 #314 RVA 0x1aa2d0)
//   - CoPopServiceDomain      (Win10 #231 RVA 0x164f00; Win11 #313 RVA 0x1aa2b0)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_COINIT_STA                    0x2u
#define G_CLSCTX_INPROC_SERVER          0x1u
#define G_REGCLS_MULTIPLEUSE            0x1u
#define G_APTTYPE_CURRENT               (-1)
#define G_APTTYPE_STA                   0
#define G_APTTYPE_MAINSTA               3
#define G_THDTYPE_PROCESSMESSAGES       1
#define G_MSHCTX_CROSSCTX               4u

#define G_CTXTYPE_CALL                  0x0001u
#define G_CTXTYPE_ENTER                 0x0002u
#define G_CTXTYPE_LEAVE                 0x0004u
#define G_CTXTYPE_RETURN                0x0008u

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_S_FALSE                       ((HRESULT)0x00000001L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_FAIL                        ((HRESULT)0x80004005L)
#define G_E_UNEXPECTED                  ((HRESULT)0x8000FFFFL)
#define G_E_INVALIDARG                  ((HRESULT)0x80070057L)
#define G_E_OUTOFMEMORY                 ((HRESULT)0x8007000EL)
#define G_CLASS_E_NOAGGREGATION         ((HRESULT)0x80040110L)
#define G_REGDB_E_IIDNOTREG             ((HRESULT)0x80040155L)
#define G_CO_E_NOTINITIALIZED           ((HRESULT)0x800401F0L)
#define G_CONTEXT_E_NOCONTEXT           ((HRESULT)0x8004E004L)
#define G_RPC_E_WRONG_THREAD            ((HRESULT)0x8001010EL)
#define G_RPC_E_DISCONNECTED            ((HRESULT)0x80010108L)

typedef struct GContextProperty {
    GUID policyId;
    DWORD flags;
    DWORD _pad;
    void *pUnk;
} GContextProperty;

typedef struct GRpcOleMessage {
    void *reserved1;
    DWORD dataRepresentation;
    DWORD _pad0;
    void *Buffer;
    DWORD cbBuffer;
    DWORD iMethod;
    void *reserved2[5];
    DWORD rpcFlags;
    DWORD _pad1;
} GRpcOleMessage;

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoCreateInstance)(const GUID *, void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoGetClassObject)(const GUID *, DWORD, void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoGetContextToken)(ULONG_PTR *);
typedef HRESULT (WINAPI *fn_CoGetObjectContext)(const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoGetDefaultContext)(int, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef HRESULT (WINAPI *fn_CoRegisterPSClsid)(const GUID *, const GUID *);
typedef HRESULT (WINAPI *fn_CoPushServiceDomain)(void *);
typedef HRESULT (WINAPI *fn_CoPopServiceDomain)(void **);
typedef HRESULT (WINAPI *fn_CoCreateObjectInContext)(void *, void *, const GUID *, void **);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG (WINAPI *fn_AddRef)(void *);
typedef ULONG (WINAPI *fn_Release)(void *);
typedef HRESULT (WINAPI *fn_CF_CreateInstance)(void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_SetProperty)(void *, const GUID *, DWORD, void *);
typedef HRESULT (WINAPI *fn_RemoveProperty)(void *, const GUID *);
typedef HRESULT (WINAPI *fn_GetProperty)(void *, const GUID *, DWORD *, void **);
typedef HRESULT (WINAPI *fn_EnumContextProps)(void *, void **);
typedef HRESULT (WINAPI *fn_Freeze)(void *);
typedef HRESULT (WINAPI *fn_SetFlags)(void *, DWORD);
typedef HRESULT (WINAPI *fn_GetFlags)(void *, DWORD *);
typedef HRESULT (WINAPI *fn_EnumNext)(void *, ULONG, GContextProperty *, ULONG *);
typedef HRESULT (WINAPI *fn_EnumSkip)(void *, ULONG);
typedef HRESULT (WINAPI *fn_EnumReset)(void *);
typedef HRESULT (WINAPI *fn_EnumClone)(void *, void **);
typedef HRESULT (WINAPI *fn_EnumCount)(void *, ULONG *);
typedef HRESULT (WINAPI *fn_GetContextId)(void *, GUID *);
typedef HRESULT (WINAPI *fn_GetAptType)(void *, int *);
typedef HRESULT (WINAPI *fn_GetThdType)(void *, int *);
typedef HRESULT (WINAPI *fn_GetLogicalTid)(void *, GUID *);
typedef HRESULT (WINAPI *fn_SetLogicalTid)(void *, const GUID *);
typedef HRESULT (WINAPI *fn_ContextCall)(void *);
typedef HRESULT (WINAPI *fn_ContextCallback)(void *, fn_ContextCall, void *, const GUID *, int, void *);
typedef HRESULT (WINAPI *fn_AddPolicy)(void *, DWORD, const GUID *, void *);
typedef HRESULT (WINAPI *fn_GetBuffer)(void *, GRpcOleMessage *, const GUID *);
typedef HRESULT (WINAPI *fn_SendReceive)(void *, GRpcOleMessage *, DWORD *);
typedef HRESULT (WINAPI *fn_FreeBuffer)(void *, GRpcOleMessage *);
typedef HRESULT (WINAPI *fn_GetDestCtx)(void *, DWORD *, void **);
typedef HRESULT (WINAPI *fn_Ping)(void *);

static const GUID G_CLSID_ObjectContext = {
    0x00000335u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IStdIdentity = {
    0x0000001Bu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_INoMarshal = {
    0xECC8691Bu, 0xC1DBu, 0x4DC0u, {0x85, 0x5E, 0x65, 0xF6, 0xC5, 0x51, 0xAF, 0x49}
};
static const GUID G_IID_IObjContext = {
    0x000001C6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IStdWrapper = {
    0x000001CAu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IComThreadingInfo = {
    0x000001CEu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IContextCallback = {
    0x000001DAu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IGetContextId = {
    0x000001DDu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPolicy = {
    0x000001C2u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPolicyMaker = {
    0x000001C4u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPSFactoryBuffer = {
    0xD5F569D0u, 0x593Bu, 0x101Au, {0xB5, 0x69, 0x08, 0x00, 0x2B, 0x2D, 0xBF, 0x7A}
};
static const GUID G_PROP_A = {
    0x17100001u, 0x1111u, 0x4222u, {0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07}
};
static const GUID G_PROP_B = {
    0x17100002u, 0x1111u, 0x4222u, {0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x08}
};
static const GUID G_POLICY_1 = {
    0x17100011u, 0x1111u, 0x4222u, {0x80, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17}
};
static const GUID G_POLICY_2 = {
    0x17100012u, 0x1111u, 0x4222u, {0x80, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x18}
};
static const GUID G_IID_TEST_PING = {
    0x17100021u, 0x2222u, 0x4333u, {0x81, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27}
};
static const GUID G_CLSID_TEST_PS = {
    0x17100022u, 0x2222u, 0x4333u, {0x81, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x28}
};
static const GUID G_CUSTOM_LTID = {
    0x17100033u, 0x3333u, 0x4444u, {0x82, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37}
};

static fn_CoGetContextToken g_pCoGetContextToken = NULL;
static fn_CoInitializeEx g_pCoInitializeEx = NULL;
static fn_CoUninitialize g_pCoUninitialize = NULL;
static fn_CoCreateInstance g_pCoCreateInstance = NULL;
static fn_CoPushServiceDomain g_pCoPushServiceDomain = NULL;
static fn_CoPopServiceDomain g_pCoPopServiceDomain = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT call_qi(void *obj, const GUID *riid, void **ppv) {
    void **v = *(void ***)obj;
    return ((fn_QI)v[0])(obj, riid, ppv);
}

static ULONG call_addref(void *obj) {
    void **v = *(void ***)obj;
    return ((fn_AddRef)v[1])(obj);
}

static ULONG call_release(void *obj) {
    void **v = *(void ***)obj;
    return ((fn_Release)v[2])(obj);
}

// ---------------------------------------------------------------------------
// Guest mock server object (IUnknown + G_IID_TEST_PING)
// ---------------------------------------------------------------------------

typedef struct GuestServer {
    void **vtbl;
    volatile LONG refs;
    ULONG_PTR qi_ctx;
    ULONG_PTR release_ctx;
    ULONG_PTR ping_ctx;
    LONG ping_count;
} GuestServer;

static HRESULT WINAPI gs_qi(void *self, const GUID *riid, void **ppv) {
    GuestServer *s = (GuestServer *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
    ULONG_PTR tok = 0;
    if (g_pCoGetContextToken && g_pCoGetContextToken(&tok) == G_S_OK) {
        s->qi_ctx = tok;
    }
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_TEST_PING)) {
        InterlockedIncrement(&s->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gs_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestServer *)self)->refs);
}

static ULONG WINAPI gs_release(void *self) {
    GuestServer *s = (GuestServer *)self;
    ULONG_PTR tok = 0;
    if (g_pCoGetContextToken && g_pCoGetContextToken(&tok) == G_S_OK) {
        s->release_ctx = tok;
    }
    return (ULONG)InterlockedDecrement(&s->refs);
}

static HRESULT WINAPI gs_ping(void *self) {
    GuestServer *s = (GuestServer *)self;
    ULONG_PTR tok = 0;
    if (g_pCoGetContextToken && g_pCoGetContextToken(&tok) == G_S_OK) {
        s->ping_ctx = tok;
    }
    s->ping_count++;
    return G_S_OK;
}

static void *g_gs_vtbl[4] = {
    (void *)gs_qi,
    (void *)gs_addref,
    (void *)gs_release,
    (void *)gs_ping
};

// ---------------------------------------------------------------------------
// Guest IPolicyMaker + IPolicy recording ordered events
// ---------------------------------------------------------------------------

static DWORD g_events[32];
static int g_event_count = 0;

typedef struct GuestPolicy {
    void **vtbl_maker;
    void **vtbl_policy;
    volatile LONG refs;
    DWORD tag;
    GUID policy_id;
} GuestPolicy;

static GuestPolicy *gp_from_pol(void *p) {
    return (GuestPolicy *)((char *)p - offsetof(GuestPolicy, vtbl_policy));
}

static HRESULT WINAPI gp_maker_qi(void *self, const GUID *riid, void **ppv) {
    GuestPolicy *gp = (GuestPolicy *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IPolicyMaker)) {
        InterlockedIncrement(&gp->refs);
        *ppv = &gp->vtbl_maker;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_IPolicy)) {
        InterlockedIncrement(&gp->refs);
        *ppv = &gp->vtbl_policy;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gp_maker_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestPolicy *)self)->refs);
}

static ULONG WINAPI gp_maker_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestPolicy *)self)->refs);
}

static HRESULT WINAPI gp_add_policies(void *self, void *ps, void *client_ctx, void *server_ctx) {
    GuestPolicy *gp = (GuestPolicy *)self;
    (void)client_ctx;
    (void)server_ctx;
    void **v = *(void ***)ps;
    return ((fn_AddPolicy)v[3])(
        ps,
        G_CTXTYPE_CALL | G_CTXTYPE_ENTER | G_CTXTYPE_LEAVE | G_CTXTYPE_RETURN,
        &gp->policy_id,
        &gp->vtbl_policy
    );
}

static HRESULT WINAPI gp_pol_qi(void *self, const GUID *riid, void **ppv) {
    return gp_maker_qi(gp_from_pol(self), riid, ppv);
}
static ULONG WINAPI gp_pol_addref(void *self) {
    return gp_maker_addref(gp_from_pol(self));
}
static ULONG WINAPI gp_pol_release(void *self) {
    return gp_maker_release(gp_from_pol(self));
}

static HRESULT gp_record(void *self, DWORD kind) {
    GuestPolicy *gp = gp_from_pol(self);
    ULONG_PTR tok = 0;
    if (g_pCoGetContextToken) {
        g_pCoGetContextToken(&tok);
    }
    if (g_event_count < 32) {
        g_events[g_event_count++] = (gp->tag << 8) | kind;
    }
    return G_S_OK;
}

static HRESULT WINAPI gp_call(void *self, void *call_obj) { (void)call_obj; return gp_record(self, 1u); }
static HRESULT WINAPI gp_enter(void *self, void *call_obj) { (void)call_obj; return gp_record(self, 2u); }
static HRESULT WINAPI gp_leave(void *self, void *call_obj) { (void)call_obj; return gp_record(self, 3u); }
static HRESULT WINAPI gp_return(void *self, void *call_obj) { (void)call_obj; return gp_record(self, 4u); }

static void *g_gp_maker_vtbl[6] = {
    (void *)gp_maker_qi,
    (void *)gp_maker_addref,
    (void *)gp_maker_release,
    (void *)gp_add_policies,
    (void *)gp_add_policies,
    (void *)gp_add_policies
};

static void *g_gp_pol_vtbl[7] = {
    (void *)gp_pol_qi,
    (void *)gp_pol_addref,
    (void *)gp_pol_release,
    (void *)gp_call,
    (void *)gp_enter,
    (void *)gp_leave,
    (void *)gp_return
};

// ---------------------------------------------------------------------------
// Guest IPSFactoryBuffer + Proxy + Stub for CoCreateObjectInContext custom IID
// ---------------------------------------------------------------------------

typedef struct GuestProxy {
    void **vtbl_buf;
    void **vtbl_iface;
    volatile LONG refs;
    void *outer;
    void *channel;
    DWORD observed_dest_ctx;
} GuestProxy;

typedef struct GuestStub {
    void **vtbl;
    volatile LONG refs;
    void *server;
} GuestStub;

typedef struct GuestPsFactory {
    void **vtbl;
    volatile LONG refs;
} GuestPsFactory;

static GuestProxy g_proxy;
static GuestStub g_stub;

static GuestProxy *gproxy_from_iface(void *p) {
    return (GuestProxy *)((char *)p - offsetof(GuestProxy, vtbl_iface));
}

static HRESULT WINAPI gproxy_buf_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&((GuestProxy *)self)->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gproxy_buf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestProxy *)self)->refs);
}
static ULONG WINAPI gproxy_buf_release(void *self) {
    GuestProxy *p = (GuestProxy *)self;
    LONG rem = InterlockedDecrement(&p->refs);
    if (rem == 0 && p->channel) {
        void *ch = p->channel;
        p->channel = NULL;
        call_release(ch);
    }
    return (ULONG)rem;
}
static HRESULT WINAPI gproxy_connect(void *self, void *ch) {
    GuestProxy *p = (GuestProxy *)self;
    if (p->channel) {
        call_release(p->channel);
        p->channel = NULL;
    }
    if (ch) {
        call_addref(ch);
        p->channel = ch;
    }
    return G_S_OK;
}
static void WINAPI gproxy_disconnect(void *self) {
    GuestProxy *p = (GuestProxy *)self;
    if (p->channel) {
        void *ch = p->channel;
        p->channel = NULL;
        call_release(ch);
    }
}

static HRESULT WINAPI gproxy_iface_qi(void *self, const GUID *riid, void **ppv) {
    return call_qi(gproxy_from_iface(self)->outer, riid, ppv);
}
static ULONG WINAPI gproxy_iface_addref(void *self) {
    return call_addref(gproxy_from_iface(self)->outer);
}
static ULONG WINAPI gproxy_iface_release(void *self) {
    return call_release(gproxy_from_iface(self)->outer);
}
static HRESULT WINAPI gproxy_iface_ping(void *self) {
    GuestProxy *p = gproxy_from_iface(self);
    if (!p->channel) return G_RPC_E_DISCONNECTED;
    void **chv = *(void ***)p->channel;
    DWORD dest_ctx = 0;
    void *dest_data = (void *)(ULONG_PTR)1;
    HRESULT hr = ((fn_GetDestCtx)chv[6])(p->channel, &dest_ctx, &dest_data);
    if (hr != G_S_OK || dest_data != NULL) return G_E_FAIL;
    p->observed_dest_ctx = dest_ctx;

    GRpcOleMessage msg;
    memset(&msg, 0, sizeof(msg));
    msg.cbBuffer = 8;
    msg.iMethod = 3;
    hr = ((fn_GetBuffer)chv[3])(p->channel, &msg, &G_IID_TEST_PING);
    if (hr != G_S_OK || msg.Buffer == NULL) return hr;
    DWORD status = 0;
    hr = ((fn_SendReceive)chv[4])(p->channel, &msg, &status);
    ((fn_FreeBuffer)chv[5])(p->channel, &msg);
    return hr;
}

static HRESULT WINAPI gstub_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&((GuestStub *)self)->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gstub_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestStub *)self)->refs);
}
static ULONG WINAPI gstub_release(void *self) {
    GuestStub *st = (GuestStub *)self;
    LONG rem = InterlockedDecrement(&st->refs);
    if (rem == 0 && st->server) {
        void *srv = st->server;
        st->server = NULL;
        call_release(srv);
    }
    return (ULONG)rem;
}
static HRESULT WINAPI gstub_connect(void *self, void *srv) {
    GuestStub *st = (GuestStub *)self;
    if (st->server) {
        call_release(st->server);
        st->server = NULL;
    }
    if (srv) {
        call_addref(srv);
        st->server = srv;
    }
    return G_S_OK;
}
static void WINAPI gstub_disconnect(void *self) {
    GuestStub *st = (GuestStub *)self;
    if (st->server) {
        void *srv = st->server;
        st->server = NULL;
        call_release(srv);
    }
}
static HRESULT WINAPI gstub_invoke(void *self, GRpcOleMessage *msg, void *ch) {
    GuestStub *st = (GuestStub *)self;
    (void)msg;
    (void)ch;
    if (!st->server) return G_RPC_E_DISCONNECTED;
    void **sv = *(void ***)st->server;
    return ((fn_Ping)sv[3])(st->server);
}
static ULONG_PTR WINAPI gstub_noop(void *self) { (void)self; return 0; }

static void *g_proxy_buf_vtbl[5] = {
    (void *)gproxy_buf_qi,
    (void *)gproxy_buf_addref,
    (void *)gproxy_buf_release,
    (void *)gproxy_connect,
    (void *)gproxy_disconnect
};
static void *g_proxy_iface_vtbl[4] = {
    (void *)gproxy_iface_qi,
    (void *)gproxy_iface_addref,
    (void *)gproxy_iface_release,
    (void *)gproxy_iface_ping
};
static void *g_stub_vtbl[10] = {
    (void *)gstub_qi,
    (void *)gstub_addref,
    (void *)gstub_release,
    (void *)gstub_connect,
    (void *)gstub_disconnect,
    (void *)gstub_invoke,
    (void *)gstub_noop,
    (void *)gstub_noop,
    (void *)gstub_noop,
    (void *)gstub_noop
};

static HRESULT WINAPI gpsf_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IPSFactoryBuffer)) {
        InterlockedIncrement(&((GuestPsFactory *)self)->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gpsf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestPsFactory *)self)->refs);
}
static ULONG WINAPI gpsf_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestPsFactory *)self)->refs);
}
static HRESULT WINAPI gpsf_create_proxy(void *self, void *outer, const GUID *riid, void **ppProxy, void **ppv) {
    (void)self;
    if (!guid_eq(riid, &G_IID_TEST_PING)) return G_E_NOINTERFACE;
    memset(&g_proxy, 0, sizeof(g_proxy));
    g_proxy.vtbl_buf = g_proxy_buf_vtbl;
    g_proxy.vtbl_iface = g_proxy_iface_vtbl;
    g_proxy.refs = 1;
    g_proxy.outer = outer;
    call_addref(outer);
    *ppProxy = &g_proxy.vtbl_buf;
    *ppv = &g_proxy.vtbl_iface;
    return G_S_OK;
}
static HRESULT WINAPI gpsf_create_stub(void *self, const GUID *riid, void *srv, void **ppStub) {
    (void)self;
    if (!guid_eq(riid, &G_IID_TEST_PING)) return G_E_NOINTERFACE;
    memset(&g_stub, 0, sizeof(g_stub));
    g_stub.vtbl = g_stub_vtbl;
    g_stub.refs = 1;
    g_stub.server = srv;
    call_addref(srv);
    *ppStub = &g_stub.vtbl;
    return G_S_OK;
}

static void *g_psf_vtbl[5] = {
    (void *)gpsf_qi,
    (void *)gpsf_addref,
    (void *)gpsf_release,
    (void *)gpsf_create_proxy,
    (void *)gpsf_create_stub
};

static ULONG_PTR g_cb_observed_ctx = 0;
static HRESULT WINAPI guest_ctx_cb(void *param) {
    ULONG_PTR *out = (ULONG_PTR *)param;
    ULONG_PTR tok = 0;
    HRESULT hr = g_pCoGetContextToken(&tok);
    g_cb_observed_ctx = tok;
    if (out) *out = tok;
    return hr;
}

// ---------------------------------------------------------------------------
// Regression hook object for lifetime, resurrection, output revalidation &
// uninitialize_thread callback reentry tests
// ---------------------------------------------------------------------------

typedef struct GuestHook GuestHook;
typedef void (*fn_HookEvent)(GuestHook *);

struct GuestHook {
    void **vtbl;
    volatile LONG refs;
    fn_HookEvent on_addref;
    fn_HookEvent on_release;
    void *arg0;
    void *arg1;
    LONG hits;
    LONG ok;
};

static HRESULT WINAPI ghook_qi(void *self, const GUID *riid, void **ppv) {
    GuestHook *h = (GuestHook *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&h->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI ghook_addref(void *self) {
    GuestHook *h = (GuestHook *)self;
    ULONG r = (ULONG)InterlockedIncrement(&h->refs);
    if (h->on_addref) h->on_addref(h);
    return r;
}

static ULONG WINAPI ghook_release(void *self) {
    GuestHook *h = (GuestHook *)self;
    ULONG r = (ULONG)InterlockedDecrement(&h->refs);
    if (h->on_release) h->on_release(h);
    return r;
}

static void *g_hook_vtbl[3] = {
    (void *)ghook_qi,
    (void *)ghook_addref,
    (void *)ghook_release
};

static void hook_reenter_dying_ctx(GuestHook *h) {
    void *primary = h->arg0;
    void *cb_iface = h->arg1;
    void *out = (void *)(ULONG_PTR)1;
    h->hits++;
    int good = 1;
    if (call_addref(primary) != 0) good = 0;
    if (call_release(primary) != 0) good = 0;
    if (call_addref(cb_iface) != 0) good = 0;
    if (call_release(cb_iface) != 0) good = 0;
    if (call_qi(primary, &G_IID_IUnknown, &out) != G_E_INVALIDARG || out != NULL) good = 0;
    out = (void *)(ULONG_PTR)1;
    if (call_qi(cb_iface, &G_IID_IUnknown, &out) != G_E_INVALIDARG || out != NULL) good = 0;
    h->ok = good;
}

static HRESULT WINAPI guest_release_cb_iface_cb(void *param) {
    ULONG rem = call_release(param);
    return (rem >= 1u) ? G_S_OK : G_E_FAIL;
}

static void hook_flip_page_readonly(GuestHook *h) {
    void *page = h->arg0;
    if (page) {
        DWORD old_prot = 0;
        h->arg0 = NULL;
        h->hits++;
        if (VirtualProtect(page, 4096, PAGE_READONLY, &old_prot)) {
            h->ok = 1;
        }
    }
}

static void hook_reenter_during_uninit(GuestHook *h) {
    ULONG_PTR tok = 0;
    void *pop_out = (void *)(ULONG_PTR)1;
    void *inner_ctx = NULL;
    int good = 1;
    h->hits++;
    if (g_pCoGetContextToken(&tok) != G_CO_E_NOTINITIALIZED) good = 0;
    if (g_pCoPopServiceDomain(&pop_out) != G_CONTEXT_E_NOCONTEXT || pop_out != NULL) good = 0;
    if (g_pCoInitializeEx(NULL, G_COINIT_STA) != G_S_OK) {
        h->ok = 0;
        return;
    }
    if (g_pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &inner_ctx) != G_S_OK || !inner_ctx) {
        good = 0;
    } else {
        if (((fn_Freeze)(*(void ***)inner_ctx)[7])(inner_ctx) != G_S_OK) good = 0;
        if (g_pCoPushServiceDomain(inner_ctx) != G_S_OK) good = 0;
        if (g_pCoGetContextToken(&tok) != G_S_OK || tok != (ULONG_PTR)inner_ctx) good = 0;
        call_release(inner_ctx);
    }
    // Nested CoUninitialize() while outer uninitialize_thread() is unwinding.
    g_pCoUninitialize();
    h->ok = good;
}

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase != NULL);

    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoCreateInstance, CoCreateInstance);
    GET(combase, fn_CoGetClassObject, CoGetClassObject);
    GET(combase, fn_CoGetContextToken, CoGetContextToken);
    GET(combase, fn_CoGetObjectContext, CoGetObjectContext);
    GET(combase, fn_CoGetDefaultContext, CoGetDefaultContext);
    GET(combase, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(combase, fn_CoRevokeClassObject, CoRevokeClassObject);
    GET(combase, fn_CoRegisterPSClsid, CoRegisterPSClsid);
    GET(combase, fn_CoPushServiceDomain, CoPushServiceDomain);
    GET(combase, fn_CoPopServiceDomain, CoPopServiceDomain);
    GET(combase, fn_CoCreateObjectInContext, CoCreateObjectInContext);
    g_pCoGetContextToken = pCoGetContextToken;
    g_pCoInitializeEx = pCoInitializeEx;
    g_pCoUninitialize = pCoUninitialize;
    g_pCoCreateInstance = pCoCreateInstance;
    g_pCoPushServiceDomain = pCoPushServiceDomain;
    g_pCoPopServiceDomain = pCoPopServiceDomain;

    // 1. Pre-initialization validation.
    GuestServer dummy;
    memset(&dummy, 0, sizeof(dummy));
    dummy.vtbl = g_gs_vtbl;
    dummy.refs = 1;

    void *pop_out = (void *)(ULONG_PTR)1;
    CHECK(pCoPushServiceDomain(NULL) == G_E_INVALIDARG);
    CHECK(pCoPushServiceDomain(&dummy) == G_CO_E_NOTINITIALIZED);
    CHECK(pCoPopServiceDomain(NULL) == G_E_INVALIDARG);
    CHECK(pCoPopServiceDomain(&pop_out) == G_CONTEXT_E_NOCONTEXT);
    CHECK(pop_out == NULL);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    ULONG_PTR def_tok = 0;
    CHECK(pCoGetContextToken(&def_tok) == G_S_OK && def_tok != 0);

    // 2. CLSID_ObjectContext producer via CoGetClassObject and CoCreateInstance.
    void *cf = NULL;
    CHECK(pCoGetClassObject(&G_CLSID_ObjectContext, G_CLSCTX_INPROC_SERVER, NULL, &G_IID_IClassFactory, &cf) == G_S_OK && cf != NULL);
    void *ctx_cf = NULL;
    CHECK(((fn_CF_CreateInstance)(*(void ***)cf)[3])(cf, NULL, &G_IID_IObjContext, &ctx_cf) == G_S_OK && ctx_cf != NULL);
    call_release(ctx_cf);
    call_release(cf);

    void *agg_out = NULL;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, &dummy, G_CLSCTX_INPROC_SERVER, &G_IID_IUnknown, &agg_out) == G_CLASS_E_NOAGGREGATION);
    CHECK(agg_out == NULL);

    void *ctx1 = NULL;
    void *ctx2 = NULL;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx1) == G_S_OK && ctx1 != NULL);
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx2) == G_S_OK && ctx2 != NULL);

    // Unfrozen context cannot be pushed.
    CHECK(pCoPushServiceDomain(ctx1) == G_E_INVALIDARG);

    // 3. IObjContext properties, enum, flags, IGetContextId, IComThreadingInfo, Freeze.
    GuestServer prop_a, prop_b;
    memset(&prop_a, 0, sizeof(prop_a));
    memset(&prop_b, 0, sizeof(prop_b));
    prop_a.vtbl = g_gs_vtbl;
    prop_a.refs = 1;
    prop_b.vtbl = g_gs_vtbl;
    prop_b.refs = 1;

    void **v1 = *(void ***)ctx1;
    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_PROP_A, 0x22u, NULL) == G_E_INVALIDARG);
    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_PROP_A, 0x22u, &prop_a) == G_S_OK);
    CHECK(prop_a.refs == 2);
    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_PROP_A, 0x44u, &prop_b) == G_E_FAIL);
    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_PROP_B, 0x33u, &prop_b) == G_S_OK);

    // Unaligned GetProperty check.
    unsigned char raw_flags[6];
    unsigned char raw_unk[10];
    memset(raw_flags, 0xAA, sizeof(raw_flags));
    memset(raw_unk, 0x55, sizeof(raw_unk));
    CHECK(((fn_GetProperty)v1[5])(ctx1, &G_PROP_A, (DWORD *)(raw_flags + 1), (void **)(raw_unk + 1)) == G_S_OK);
    CHECK(raw_flags[0] == 0xAA && raw_flags[5] == 0xAA);
    CHECK(raw_unk[0] == 0x55 && raw_unk[9] == 0x55);
    DWORD got_flags = 0;
    void *got_unk = NULL;
    memcpy(&got_flags, raw_flags + 1, sizeof(DWORD));
    memcpy(&got_unk, raw_unk + 1, sizeof(void *));
    CHECK(got_flags == 0x22u && got_unk == &prop_a);
    call_release(got_unk);

    // EnumContextProps: Count, Next, Reset, Skip, Clone.
    void *ep = NULL;
    CHECK(((fn_EnumContextProps)v1[6])(ctx1, &ep) == G_S_OK && ep != NULL);
    void **ev = *(void ***)ep;
    ULONG cnt = 0;
    CHECK(((fn_EnumCount)ev[7])(ep, &cnt) == G_S_OK && cnt == 2u);
    GContextProperty arr[2];
    ULONG fetched = 0;
    CHECK(((fn_EnumNext)ev[3])(ep, 2u, arr, &fetched) == G_S_OK && fetched == 2u);
    CHECK(guid_eq(&arr[0].policyId, &G_PROP_A) && arr[0].pUnk == &prop_a);
    CHECK(guid_eq(&arr[1].policyId, &G_PROP_B) && arr[1].pUnk == &prop_b);
    call_release(arr[0].pUnk);
    call_release(arr[1].pUnk);
    CHECK(((fn_EnumReset)ev[5])(ep) == G_S_OK);
    CHECK(((fn_EnumSkip)ev[4])(ep, 1u) == G_S_OK);
    void *ep_clone = NULL;
    CHECK(((fn_EnumClone)ev[6])(ep, &ep_clone) == G_S_OK && ep_clone != NULL);
    fetched = 0;
    CHECK(((fn_EnumNext)(*(void ***)ep_clone)[3])(ep_clone, 2u, arr, &fetched) == G_S_FALSE && fetched == 1u);
    CHECK(guid_eq(&arr[0].policyId, &G_PROP_B));
    call_release(arr[0].pUnk);
    call_release(ep_clone);
    call_release(ep);

    CHECK(((fn_RemoveProperty)v1[4])(ctx1, &G_PROP_B) == G_S_OK);
    CHECK(prop_b.refs == 1);

    // Attach two IPolicyMaker properties before Freeze.
    GuestPolicy pol1, pol2;
    memset(&pol1, 0, sizeof(pol1));
    memset(&pol2, 0, sizeof(pol2));
    pol1.vtbl_maker = g_gp_maker_vtbl;
    pol1.vtbl_policy = g_gp_pol_vtbl;
    pol1.refs = 1;
    pol1.tag = 1u;
    pol1.policy_id = G_POLICY_1;
    pol2.vtbl_maker = g_gp_maker_vtbl;
    pol2.vtbl_policy = g_gp_pol_vtbl;
    pol2.refs = 1;
    pol2.tag = 2u;
    pol2.policy_id = G_POLICY_2;

    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_POLICY_1, 0u, &pol1) == G_S_OK);
    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_POLICY_2, 0u, &pol2) == G_S_OK);

    // Context flags + Freeze.
    CHECK(((fn_SetFlags)v1[11])(ctx1, 0x40u) == G_S_OK);
    DWORD ctx_flags = 0;
    CHECK(((fn_GetFlags)v1[13])(ctx1, &ctx_flags) == G_S_OK && ctx_flags == 0x40u);
    CHECK(((fn_Freeze)v1[7])(ctx1) == G_S_OK);
    CHECK(((fn_GetFlags)v1[13])(ctx1, &ctx_flags) == G_S_OK && (ctx_flags & 1u) == 1u);
    CHECK(((fn_SetProperty)v1[3])(ctx1, &G_PROP_B, 0u, &prop_b) == G_E_FAIL);
    CHECK(((fn_RemoveProperty)v1[4])(ctx1, &G_PROP_A) == G_E_FAIL);
    CHECK(((fn_SetFlags)v1[11])(ctx1, 0x80u) == G_E_UNEXPECTED);
    CHECK(((fn_Freeze)(*(void ***)ctx2)[7])(ctx2) == G_S_OK);

    // IGetContextId & IComThreadingInfo.
    void *id1 = NULL, *id2 = NULL;
    GUID g1, g2;
    memset(&g1, 0, sizeof(g1));
    memset(&g2, 0, sizeof(g2));
    CHECK(call_qi(ctx1, &G_IID_IGetContextId, &id1) == G_S_OK && id1 != NULL);
    CHECK(call_qi(ctx2, &G_IID_IGetContextId, &id2) == G_S_OK && id2 != NULL);
    CHECK(((fn_GetContextId)(*(void ***)id1)[3])(id1, &g1) == G_S_OK);
    CHECK(((fn_GetContextId)(*(void ***)id2)[3])(id2, &g2) == G_S_OK);
    CHECK(!guid_eq(&g1, &g2));
    call_release(id1);
    call_release(id2);

    void *thd = NULL;
    int apt_t = -99, thd_t = -99;
    GUID ltid;
    CHECK(call_qi(ctx1, &G_IID_IComThreadingInfo, &thd) == G_S_OK && thd != NULL);
    void **tv = *(void ***)thd;
    CHECK(((fn_GetAptType)tv[3])(thd, &apt_t) == G_S_OK && (apt_t == G_APTTYPE_STA || apt_t == G_APTTYPE_MAINSTA));
    CHECK(((fn_GetThdType)tv[4])(thd, &thd_t) == G_S_OK && thd_t == G_THDTYPE_PROCESSMESSAGES);
    CHECK(((fn_SetLogicalTid)tv[6])(thd, &G_CUSTOM_LTID) == G_S_OK);
    CHECK(((fn_GetLogicalTid)tv[5])(thd, &ltid) == G_S_OK && guid_eq(&ltid, &G_CUSTOM_LTID));
    call_release(thd);

    // 4. CoPushServiceDomain / CoPopServiceDomain + policy order + nesting.
    g_event_count = 0;
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    ULONG_PTR cur_tok = 0;
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == (ULONG_PTR)ctx1);

    void *cur_obj = NULL;
    CHECK(pCoGetObjectContext(&G_IID_IObjContext, &cur_obj) == G_S_OK && cur_obj == ctx1);
    call_release(cur_obj);

    void *def_obj = NULL;
    CHECK(pCoGetDefaultContext(G_APTTYPE_CURRENT, &G_IID_IObjContext, &def_obj) == G_S_OK && (ULONG_PTR)def_obj == def_tok);
    call_release(def_obj);

    // Pushing already-current context returns E_INVALIDARG.
    CHECK(pCoPushServiceDomain(ctx1) == G_E_INVALIDARG);

    // Forward Call/Enter policy order.
    CHECK(g_event_count == 4);
    CHECK(g_events[0] == ((1u << 8) | 1u));
    CHECK(g_events[1] == ((2u << 8) | 1u));
    CHECK(g_events[2] == ((1u << 8) | 2u));
    CHECK(g_events[3] == ((2u << 8) | 2u));

    // Nested push ctx2 + unaligned CoPopServiceDomain.
    CHECK(pCoPushServiceDomain(ctx2) == G_S_OK);
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == (ULONG_PTR)ctx2);

    unsigned char raw_pop[10];
    memset(raw_pop, 0xC3, sizeof(raw_pop));
    CHECK(pCoPopServiceDomain((void **)(raw_pop + 1)) == G_S_OK);
    CHECK(raw_pop[0] == 0xC3 && raw_pop[9] == 0xC3);
    void *pop2 = NULL;
    memcpy(&pop2, raw_pop + 1, sizeof(void *));
    CHECK(pop2 == ctx2);
    call_release(pop2);
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == (ULONG_PTR)ctx1);

    g_event_count = 0;
    void *pop1 = NULL;
    CHECK(pCoPopServiceDomain(&pop1) == G_S_OK && pop1 == ctx1);
    call_release(pop1);
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == def_tok);

    // Reverse Leave/Return policy order.
    CHECK(g_event_count == 4);
    CHECK(g_events[0] == ((2u << 8) | 3u));
    CHECK(g_events[1] == ((1u << 8) | 3u));
    CHECK(g_events[2] == ((2u << 8) | 4u));
    CHECK(g_events[3] == ((1u << 8) | 4u));

    // Extra pop fails with CONTEXT_E_NOCONTEXT.
    CHECK(pCoPopServiceDomain(&pop1) == G_CONTEXT_E_NOCONTEXT && pop1 == NULL);

    // IContextCallback::ContextCallback switches into ctx2 and restores default.
    void *cb_iface = NULL;
    CHECK(call_qi(ctx2, &G_IID_IContextCallback, &cb_iface) == G_S_OK && cb_iface != NULL);
    ULONG_PTR cb_tok = 0;
    CHECK(((fn_ContextCallback)(*(void ***)cb_iface)[3])(cb_iface, guest_ctx_cb, &cb_tok, &G_IID_IContextCallback, 5, NULL) == G_S_OK);
    CHECK(cb_tok == (ULONG_PTR)ctx2 && g_cb_observed_ctx == (ULONG_PTR)ctx2);
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == def_tok);
    call_release(cb_iface);

    // 5. CoCreateObjectInContext validation, affinity, and cross-context proxy/stub.
    GuestServer srv;
    memset(&srv, 0, sizeof(srv));
    srv.vtbl = g_gs_vtbl;
    srv.refs = 1;

    void *out = (void *)(ULONG_PTR)1;
    CHECK(pCoCreateObjectInContext(&srv, ctx1, &G_IID_IUnknown, NULL) == G_E_POINTER);
    CHECK(pCoCreateObjectInContext(&srv, ctx1, &G_IID_IStdIdentity, &out) == G_E_NOINTERFACE && out == NULL);
    CHECK(pCoCreateObjectInContext(&srv, ctx1, &G_IID_INoMarshal, &out) == G_E_NOINTERFACE && out == NULL);
    CHECK(pCoCreateObjectInContext(&srv, &srv, &G_IID_IUnknown, &out) == G_E_INVALIDARG && out == NULL);
    CHECK(pCoCreateObjectInContext(&srv, (void *)def_tok, &G_IID_IUnknown, &out) == G_E_INVALIDARG && out == NULL);
    CHECK(pCoCreateObjectInContext(&srv, ctx1, &G_IID_TEST_PING, &out) == G_REGDB_E_IIDNOTREG && out == NULL);

    // Wrap for IID_IUnknown -> server QI runs inside ctx1.
    void *wrapped = NULL;
    CHECK(pCoCreateObjectInContext(&srv, ctx1, &G_IID_IUnknown, &wrapped) == G_S_OK && wrapped != NULL);
    CHECK(wrapped != &srv && srv.qi_ctx == (ULONG_PTR)ctx1);

    void *std_w = NULL;
    CHECK(call_qi(wrapped, &G_IID_IStdWrapper, &std_w) == G_S_OK && std_w == wrapped);
    call_release(std_w);

    // Calling wrapper QI from ctx2 returns RPC_E_WRONG_THREAD.
    CHECK(pCoPushServiceDomain(ctx2) == G_S_OK);
    CHECK(call_qi(wrapped, &G_IID_IUnknown, &std_w) == G_RPC_E_WRONG_THREAD && std_w == NULL);
    CHECK(pCoPopServiceDomain(&pop2) == G_S_OK && pop2 == ctx2);
    call_release(pop2);

    // Register IPSFactoryBuffer for G_IID_TEST_PING and test cross-context channel call.
    GuestPsFactory psf;
    memset(&psf, 0, sizeof(psf));
    psf.vtbl = g_psf_vtbl;
    psf.refs = 1;
    DWORD reg_cookie = 0;
    CHECK(pCoRegisterClassObject(&G_CLSID_TEST_PS, &psf, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &reg_cookie) == G_S_OK);
    CHECK(pCoRegisterPSClsid(&G_IID_TEST_PING, &G_CLSID_TEST_PS) == G_S_OK);

    void *proxy_iface = NULL;
    CHECK(pCoCreateObjectInContext(&srv, ctx1, &G_IID_TEST_PING, &proxy_iface) == G_S_OK && proxy_iface != NULL);
    CHECK(((fn_Ping)(*(void ***)proxy_iface)[3])(proxy_iface) == G_S_OK);
    CHECK(g_proxy.observed_dest_ctx == G_MSHCTX_CROSSCTX);
    CHECK(srv.ping_count == 1 && srv.ping_ctx == (ULONG_PTR)ctx1);
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == def_tok);

    call_release(proxy_iface);
    call_release(wrapped);
    CHECK(srv.release_ctx == (ULONG_PTR)ctx1);
    CHECK(srv.refs == 1);

    CHECK(pCoRevokeClassObject(reg_cookie) == G_S_OK);

    // 6. Teardown unwind when CoUninitialize runs with an active service domain.
    CHECK(pCoPushServiceDomain(ctx2) == G_S_OK);
    call_release(ctx2);
    call_release(ctx1);
    pCoUninitialize();

    CHECK(prop_a.refs == 1);
    CHECK(pol1.refs == 1);
    CHECK(pol2.refs == 1);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(pCoPopServiceDomain(&pop1) == G_CONTEXT_E_NOCONTEXT && pop1 == NULL);
    pCoUninitialize();

    // 7. Regressions: resurrection/secondary-iface reentrant Release, callback
    //    validation, output revalidation, bounds, and uninitialize_thread reentry.
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    ULONG_PTR reg_def_tok = 0;
    CHECK(pCoGetContextToken(&reg_def_tok) == G_S_OK && reg_def_tok != 0);

    // 7A. Dying GuestObjectContext cannot be resurrected from property Release
    //     callback via primary or secondary IContextCallback.
    void *ctx_r = NULL;
    void *cb_r = NULL;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx_r) == G_S_OK);
    CHECK(call_qi(ctx_r, &G_IID_IContextCallback, &cb_r) == G_S_OK && cb_r != NULL);

    GuestHook h_die;
    memset(&h_die, 0, sizeof(h_die));
    h_die.vtbl = g_hook_vtbl;
    h_die.refs = 1;
    h_die.on_release = hook_reenter_dying_ctx;
    h_die.arg0 = ctx_r;
    h_die.arg1 = cb_r;
    CHECK(((fn_SetProperty)(*(void ***)ctx_r)[3])(ctx_r, &G_PROP_A, 0u, &h_die) == G_S_OK);
    CHECK(call_release(ctx_r) == 1u);
    CHECK(call_release(cb_r) == 0u);
    CHECK(h_die.hits == 1 && h_die.ok == 1 && h_die.refs == 1);

    // Secondary IContextCallback released inside ContextCallback tears down cleanly on exit.
    void *ctx_r2 = NULL;
    void *cb_r2 = NULL;
    GuestServer prop_r2;
    memset(&prop_r2, 0, sizeof(prop_r2));
    prop_r2.vtbl = g_gs_vtbl;
    prop_r2.refs = 1;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx_r2) == G_S_OK);
    CHECK(((fn_SetProperty)(*(void ***)ctx_r2)[3])(ctx_r2, &G_PROP_A, 0u, &prop_r2) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx_r2)[7])(ctx_r2) == G_S_OK);
    CHECK(call_qi(ctx_r2, &G_IID_IContextCallback, &cb_r2) == G_S_OK && cb_r2 != NULL);
    CHECK(call_release(ctx_r2) == 1u);
    CHECK(((fn_ContextCallback)(*(void ***)cb_r2)[3])(cb_r2, guest_release_cb_iface_cb, cb_r2, &G_IID_IContextCallback, 5, NULL) == G_S_OK);
    CHECK(prop_r2.refs == 1);

    // 7B. Non-executable callback rejection & output pointer revalidation across AddRef.
    void *ctx_v = NULL;
    void *cb_v = NULL;
    unsigned char non_exec_buf[16];
    memset(non_exec_buf, 0xC3, sizeof(non_exec_buf));
    void *bad_vtbl[3] = { non_exec_buf, non_exec_buf, non_exec_buf };
    void **bad_obj = bad_vtbl;

    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx_v) == G_S_OK);
    CHECK(((fn_SetProperty)(*(void ***)ctx_v)[3])(ctx_v, &G_PROP_A, 0u, &bad_obj) == G_E_INVALIDARG);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    GuestHook h_ro;
    memset(&h_ro, 0, sizeof(h_ro));
    h_ro.vtbl = g_hook_vtbl;
    h_ro.refs = 1;
    h_ro.on_addref = hook_flip_page_readonly;
    CHECK(((fn_SetProperty)(*(void ***)ctx_v)[3])(ctx_v, &G_PROP_A, 0x55u, &h_ro) == G_S_OK);
    CHECK(h_ro.refs == 2);
    h_ro.arg0 = ro_page;
    DWORD ro_flags = 0;
    CHECK(((fn_GetProperty)(*(void ***)ctx_v)[5])(ctx_v, &G_PROP_A, &ro_flags, (void **)ro_page) == G_E_POINTER);
    CHECK(h_ro.hits == 1 && h_ro.ok == 1 && h_ro.refs == 2);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READWRITE, &old_prot) != 0);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);

    CHECK(((fn_Freeze)(*(void ***)ctx_v)[7])(ctx_v) == G_S_OK);
    CHECK(call_qi(ctx_v, &G_IID_IContextCallback, &cb_v) == G_S_OK && cb_v != NULL);
    CHECK(((fn_ContextCallback)(*(void ***)cb_v)[3])(cb_v, (fn_ContextCall)(void *)non_exec_buf, NULL, &G_IID_IContextCallback, 5, NULL) == G_E_POINTER);
    call_release(cb_v);
    call_release(ctx_v);
    CHECK(h_ro.refs == 1);

    // 7C. Bounded service-domain frames (128 cap) & bounded RPC channel buffers.
    void *ctx_a = NULL;
    void *ctx_b = NULL;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx_a) == G_S_OK);
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx_b) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx_a)[7])(ctx_a) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx_b)[7])(ctx_b) == G_S_OK);
    for (int i = 0; i < 128; i++) {
        CHECK(pCoPushServiceDomain((i & 1) ? ctx_b : ctx_a) == G_S_OK);
    }
    CHECK(pCoPushServiceDomain(ctx_a) == G_E_OUTOFMEMORY);
    for (int i = 127; i >= 0; i--) {
        void *pop_i = NULL;
        CHECK(pCoPopServiceDomain(&pop_i) == G_S_OK && pop_i == ((i & 1) ? ctx_b : ctx_a));
        call_release(pop_i);
    }
    CHECK(pCoGetContextToken(&cur_tok) == G_S_OK && cur_tok == reg_def_tok);

    // Bounded RPC channel buffers via CoCreateObjectInContext proxy channel.
    DWORD reg_cookie2 = 0;
    CHECK(pCoRegisterClassObject(&G_CLSID_TEST_PS, &psf, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &reg_cookie2) == G_S_OK);
    CHECK(pCoRegisterPSClsid(&G_IID_TEST_PING, &G_CLSID_TEST_PS) == G_S_OK);
    void *proxy2 = NULL;
    CHECK(pCoCreateObjectInContext(&srv, ctx_a, &G_IID_TEST_PING, &proxy2) == G_S_OK && proxy2 != NULL);
    CHECK(g_proxy.channel != NULL);
    {
        void **chv = *(void ***)g_proxy.channel;
        GRpcOleMessage big_msg;
        memset(&big_msg, 0, sizeof(big_msg));
        big_msg.cbBuffer = (16u * 1024u * 1024u) + 1u;
        big_msg.iMethod = 3;
        CHECK(((fn_GetBuffer)chv[3])(g_proxy.channel, &big_msg, &G_IID_TEST_PING) == G_E_OUTOFMEMORY);

        GRpcOleMessage bufs[64];
        for (int i = 0; i < 64; i++) {
            memset(&bufs[i], 0, sizeof(bufs[i]));
            bufs[i].cbBuffer = 32;
            bufs[i].iMethod = 3;
            CHECK(((fn_GetBuffer)chv[3])(g_proxy.channel, &bufs[i], &G_IID_TEST_PING) == G_S_OK && bufs[i].Buffer != NULL);
        }
        GRpcOleMessage over_msg;
        memset(&over_msg, 0, sizeof(over_msg));
        over_msg.cbBuffer = 32;
        over_msg.iMethod = 3;
        CHECK(((fn_GetBuffer)chv[3])(g_proxy.channel, &over_msg, &G_IID_TEST_PING) == G_E_OUTOFMEMORY);
        CHECK(((fn_FreeBuffer)chv[5])(g_proxy.channel, &bufs[0]) == G_S_OK);
        CHECK(((fn_GetBuffer)chv[3])(g_proxy.channel, &over_msg, &G_IID_TEST_PING) == G_S_OK && over_msg.Buffer != NULL);
        CHECK(((fn_FreeBuffer)chv[5])(g_proxy.channel, &over_msg) == G_S_OK);
        for (int i = 1; i < 64; i++) {
            CHECK(((fn_FreeBuffer)chv[5])(g_proxy.channel, &bufs[i]) == G_S_OK);
        }
    }
    call_release(proxy2);
    CHECK(pCoRevokeClassObject(reg_cookie2) == G_S_OK);
    call_release(ctx_b);
    call_release(ctx_a);

    // 7D. uninitialize_thread callback reentry after PROXY_APARTMENT cleared to None.
    void *ctx_u = NULL;
    GuestHook h_uninit;
    memset(&h_uninit, 0, sizeof(h_uninit));
    h_uninit.vtbl = g_hook_vtbl;
    h_uninit.refs = 1;
    h_uninit.on_release = hook_reenter_during_uninit;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx_u) == G_S_OK);
    CHECK(((fn_SetProperty)(*(void ***)ctx_u)[3])(ctx_u, &G_PROP_A, 0u, &h_uninit) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx_u)[7])(ctx_u) == G_S_OK);
    CHECK(pCoPushServiceDomain(ctx_u) == G_S_OK);
    call_release(ctx_u);
    pCoUninitialize();
    CHECK(h_uninit.hits == 1 && h_uninit.ok == 1 && h_uninit.refs == 1);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(pCoPopServiceDomain(&pop1) == G_CONTEXT_E_NOCONTEXT && pop1 == NULL);
    pCoUninitialize();

    CHECK(FreeLibrary(combase) == TRUE);
    puts("PASS zero_ctx171");
    return 0;
}
