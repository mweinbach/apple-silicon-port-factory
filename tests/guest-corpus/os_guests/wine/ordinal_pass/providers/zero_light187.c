// Dynamic Win64 guest test for verified guest-local combase.dll object
// deactivation/reactivation exports replacing Wine 12 stubs in db/wine12_exports.tsv:
//   - CoDeactivateObject (Win11 22H2 #262 RVA 0x1ce8d0; 24H2 #263 RVA 0x1a62e0)
//   - CoReactivateObject (Win11 22H2 #317 RVA 0x1ced20; 24H2 #318 RVA 0x1a6470)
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

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_FAIL                        ((HRESULT)0x80004005L)
#define G_E_UNEXPECTED                  ((HRESULT)0x8000FFFFL)
#define G_E_INVALIDARG                  ((HRESULT)0x80070057L)
#define G_CO_E_OBJNOTCONNECTED          ((HRESULT)0x800401FDL)
#define G_RPC_E_DISCONNECTED            ((HRESULT)0x80010108L)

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
typedef HRESULT (WINAPI *fn_CoGetContextToken)(ULONG_PTR *);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef HRESULT (WINAPI *fn_CoRegisterPSClsid)(const GUID *, const GUID *);
typedef HRESULT (WINAPI *fn_CoPushServiceDomain)(void *);
typedef HRESULT (WINAPI *fn_CoPopServiceDomain)(void **);
typedef HRESULT (WINAPI *fn_CoCreateObjectInContext)(void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoDeactivateObject)(void *, void **);
typedef HRESULT (WINAPI *fn_CoReactivateObject)(void *, void *);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG (WINAPI *fn_AddRef)(void *);
typedef ULONG (WINAPI *fn_Release)(void *);
typedef HRESULT (WINAPI *fn_Freeze)(void *);
typedef HRESULT (WINAPI *fn_DisconnectObject)(void *, DWORD);
typedef BOOL (WINAPI *fn_IsServer)(void *);
typedef BOOL (WINAPI *fn_IsDeactivated)(void *);
typedef HRESULT (WINAPI *fn_GetIdentity)(void *, void **);
typedef HRESULT (WINAPI *fn_GetBuffer)(void *, GRpcOleMessage *, const GUID *);
typedef HRESULT (WINAPI *fn_SendReceive)(void *, GRpcOleMessage *, DWORD *);
typedef HRESULT (WINAPI *fn_FreeBuffer)(void *, GRpcOleMessage *);
typedef HRESULT (WINAPI *fn_Ping)(void *);

static const GUID G_CLSID_ObjectContext = {
    0x00000335u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IObjContext = {
    0x000001C6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IStdWrapper = {
    0x000001CAu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IStdIDObject = {
    0x000001D1u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IComObjIdentity = {
    0x000001D7u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPSFactoryBuffer = {
    0xD5F569D0u, 0x593Bu, 0x101Au, {0xB5, 0x69, 0x08, 0x00, 0x2B, 0x2D, 0xBF, 0x7A}
};
static const GUID G_IID_TEST_PING = {
    0x18700011u, 0x2222u, 0x4333u, {0x81, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27}
};
static const GUID G_IID_TEST_OTHER = {
    0x18700012u, 0x2222u, 0x4333u, {0x81, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x28}
};
static const GUID G_CLSID_TEST_PS = {
    0x18700013u, 0x2222u, 0x4333u, {0x81, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x29}
};

static fn_CoGetContextToken g_pCoGetContextToken = NULL;
static fn_CoDeactivateObject g_pCoDeactivateObject = NULL;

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
// Dual-vtable guest server (IUnknown + G_IID_TEST_PING) with optional reentry
// ---------------------------------------------------------------------------

typedef struct GuestServer {
    void **vtbl_unk;
    void **vtbl_ping;
    volatile LONG refs;
    LONG ping_count;
    ULONG_PTR ping_ctx;
    int fail_unk_qi;
    int fail_ping_qi;
    void *protect_readonly_on_addref;
    void *protect_readonly_on_release;
    void *reenter_disconnect_wrapper;
    HRESULT reenter_deactivate_hr;
    int reenter_ran;
} GuestServer;

static GuestServer *gs_from_ping(void *p) {
    return (GuestServer *)((char *)p - offsetof(GuestServer, vtbl_ping));
}

static HRESULT WINAPI gs_qi(void *self, const GUID *riid, void **ppv) {
    GuestServer *s = (GuestServer *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        if (s->fail_unk_qi) return G_E_NOINTERFACE;
        InterlockedIncrement(&s->refs);
        *ppv = &s->vtbl_unk;
        return G_S_OK;
    }
    if (guid_eq(riid, &G_IID_TEST_PING)) {
        if (s->fail_ping_qi) return G_E_NOINTERFACE;
        InterlockedIncrement(&s->refs);
        *ppv = &s->vtbl_ping;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gs_addref(void *self) {
    GuestServer *s = (GuestServer *)self;
    LONG r = InterlockedIncrement(&s->refs);
    if (s->protect_readonly_on_addref != NULL) {
        void *page = s->protect_readonly_on_addref;
        DWORD old_prot = 0;
        s->protect_readonly_on_addref = NULL;
        VirtualProtect(page, 4096, PAGE_READONLY, &old_prot);
    }
    return (ULONG)r;
}

static ULONG WINAPI gs_release(void *self) {
    GuestServer *s = (GuestServer *)self;
    LONG rem = InterlockedDecrement(&s->refs);
    if (s->protect_readonly_on_release != NULL) {
        void *page = s->protect_readonly_on_release;
        DWORD old_prot = 0;
        s->protect_readonly_on_release = NULL;
        VirtualProtect(page, 4096, PAGE_READONLY, &old_prot);
    }
    if (s->reenter_disconnect_wrapper != NULL) {
        void *w = s->reenter_disconnect_wrapper;
        s->reenter_disconnect_wrapper = NULL;
        void *nested = (void *)(ULONG_PTR)1;
        s->reenter_deactivate_hr = g_pCoDeactivateObject(self, &nested);
        s->reenter_ran = (nested == NULL) ? 1 : -1;
        void **wv = *(void ***)w;
        ((fn_DisconnectObject)wv[8])(w, 0);
    }
    return (ULONG)rem;
}

static HRESULT WINAPI gs_ping_qi(void *self, const GUID *riid, void **ppv) {
    return gs_qi(gs_from_ping(self), riid, ppv);
}

static ULONG WINAPI gs_ping_addref(void *self) {
    return gs_addref(gs_from_ping(self));
}

static ULONG WINAPI gs_ping_release(void *self) {
    return gs_release(gs_from_ping(self));
}

static HRESULT WINAPI gs_ping(void *self) {
    GuestServer *s = gs_from_ping(self);
    ULONG_PTR tok = 0;
    if (g_pCoGetContextToken && g_pCoGetContextToken(&tok) == G_S_OK) {
        s->ping_ctx = tok;
    }
    s->ping_count++;
    return G_S_OK;
}

static void *g_gs_unk_vtbl[3] = {
    (void *)gs_qi,
    (void *)gs_addref,
    (void *)gs_release
};

static void *g_gs_ping_vtbl[4] = {
    (void *)gs_ping_qi,
    (void *)gs_ping_addref,
    (void *)gs_ping_release,
    (void *)gs_ping
};

static void init_server(GuestServer *s) {
    memset(s, 0, sizeof(*s));
    s->vtbl_unk = g_gs_unk_vtbl;
    s->vtbl_ping = g_gs_ping_vtbl;
    s->refs = 1;
}

// ---------------------------------------------------------------------------
// Forged guest object claiming IID_IStdIDObject (must be rejected)
// ---------------------------------------------------------------------------

typedef struct ForgedCookie {
    void **vtbl;
    volatile LONG refs;
} ForgedCookie;

static HRESULT WINAPI forged_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_IStdIDObject)) {
        InterlockedIncrement(&((ForgedCookie *)self)->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI forged_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((ForgedCookie *)self)->refs);
}

static ULONG WINAPI forged_release(void *self) {
    return (ULONG)InterlockedDecrement(&((ForgedCookie *)self)->refs);
}

static void *g_forged_vtbl[3] = {
    (void *)forged_qi,
    (void *)forged_addref,
    (void *)forged_release
};

// ---------------------------------------------------------------------------
// Guest IPSFactoryBuffer + IRpcProxyBuffer + IRpcStubBuffer
// ---------------------------------------------------------------------------

typedef struct GuestProxy {
    void **vtbl_buf;
    void **vtbl_iface;
    volatile LONG refs;
    void *outer;
    void *channel;
} GuestProxy;

typedef struct GuestStub {
    void **vtbl;
    volatile LONG refs;
    void *server;
    LONG disconnects;
    LONG connects;
    int fail_next_connect;
    void *disconnect_wrapper_on_connect;
    void *release_cookie_on_connect;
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
    GRpcOleMessage msg;
    memset(&msg, 0, sizeof(msg));
    msg.cbBuffer = 8;
    msg.iMethod = 3;
    HRESULT hr = ((fn_GetBuffer)chv[3])(p->channel, &msg, &G_IID_TEST_PING);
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
    st->connects++;
    if (st->fail_next_connect) {
        st->fail_next_connect = 0;
        return G_E_FAIL;
    }
    if (st->server) {
        call_release(st->server);
        st->server = NULL;
    }
    if (srv) {
        call_addref(srv);
        st->server = srv;
    }
    if (st->disconnect_wrapper_on_connect != NULL) {
        void *w = st->disconnect_wrapper_on_connect;
        st->disconnect_wrapper_on_connect = NULL;
        void **wv = *(void ***)w;
        ((fn_DisconnectObject)wv[8])(w, 0);
    }
    if (st->release_cookie_on_connect != NULL) {
        void *c = st->release_cookie_on_connect;
        st->release_cookie_on_connect = NULL;
        call_release(c);
        call_release(c);
    }
    return G_S_OK;
}

static void WINAPI gstub_disconnect(void *self) {
    GuestStub *st = (GuestStub *)self;
    st->disconnects++;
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

static ULONG_PTR WINAPI gstub_noop(void *self) {
    (void)self;
    return 0;
}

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

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase != NULL);

    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoCreateInstance, CoCreateInstance);
    GET(combase, fn_CoGetContextToken, CoGetContextToken);
    GET(combase, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(combase, fn_CoRevokeClassObject, CoRevokeClassObject);
    GET(combase, fn_CoRegisterPSClsid, CoRegisterPSClsid);
    GET(combase, fn_CoPushServiceDomain, CoPushServiceDomain);
    GET(combase, fn_CoPopServiceDomain, CoPopServiceDomain);
    GET(combase, fn_CoCreateObjectInContext, CoCreateObjectInContext);
    GET(combase, fn_CoDeactivateObject, CoDeactivateObject);
    GET(combase, fn_CoReactivateObject, CoReactivateObject);
    g_pCoGetContextToken = pCoGetContextToken;
    g_pCoDeactivateObject = pCoDeactivateObject;

    // 1. Pre-initialization and negative argument validation.
    GuestServer srv1, srv2, srv3, srv_other;
    init_server(&srv1);
    init_server(&srv2);
    init_server(&srv3);
    init_server(&srv_other);

    void *cookie_out = (void *)(ULONG_PTR)1;
    CHECK(pCoDeactivateObject(&srv1, NULL) == G_E_POINTER);
    CHECK(pCoDeactivateObject(NULL, &cookie_out) == G_E_INVALIDARG && cookie_out == NULL);

    cookie_out = (void *)(ULONG_PTR)1;
    CHECK(pCoDeactivateObject(&srv1, &cookie_out) == G_CO_E_OBJNOTCONNECTED && cookie_out == NULL);

    srv1.fail_unk_qi = 1;
    cookie_out = (void *)(ULONG_PTR)1;
    CHECK(pCoDeactivateObject(&srv1, &cookie_out) == G_E_UNEXPECTED && cookie_out == NULL);
    srv1.fail_unk_qi = 0;

    ForgedCookie forged;
    forged.vtbl = g_forged_vtbl;
    forged.refs = 1;
    CHECK(pCoReactivateObject(NULL, &srv1) == G_E_INVALIDARG);
    CHECK(pCoReactivateObject(&srv1, NULL) == G_E_INVALIDARG);
    CHECK(pCoReactivateObject(&srv1, &srv1) == G_E_INVALIDARG);
    CHECK(pCoReactivateObject(&srv1, &forged) == G_E_INVALIDARG);
    CHECK(forged.refs == 1);

    // 2. Initialize COM and create two frozen contexts + proxy/stub factory.
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    ULONG_PTR def_tok = 0;
    CHECK(pCoGetContextToken(&def_tok) == G_S_OK && def_tok != 0);

    void *ctx1 = NULL;
    void *ctx2 = NULL;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx1) == G_S_OK && ctx1 != NULL);
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx2) == G_S_OK && ctx2 != NULL);
    CHECK(((fn_Freeze)(*(void ***)ctx1)[7])(ctx1) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx2)[7])(ctx2) == G_S_OK);

    GuestPsFactory psf;
    psf.vtbl = g_psf_vtbl;
    psf.refs = 1;
    DWORD reg_cookie = 0;
    CHECK(pCoRegisterClassObject(&G_CLSID_TEST_PS, &psf, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &reg_cookie) == G_S_OK);
    CHECK(pCoRegisterPSClsid(&G_IID_TEST_PING, &G_CLSID_TEST_PS) == G_S_OK);

    // 3. Wrap srv1 in ctx1, verify proxy dispatch, deactivate, verify cookie & detached state.
    void *proxy = NULL;
    CHECK(pCoCreateObjectInContext(&srv1, ctx1, &G_IID_TEST_PING, &proxy) == G_S_OK && proxy != NULL);
    void *wrapper = NULL;
    CHECK(call_qi(proxy, &G_IID_IStdWrapper, &wrapper) == G_S_OK && wrapper != NULL);

    CHECK(((fn_Ping)(*(void ***)proxy)[3])(proxy) == G_S_OK);
    CHECK(srv1.ping_count == 1 && srv1.ping_ctx == (ULONG_PTR)ctx1);

    // Wrong context cannot deactivate.
    cookie_out = (void *)(ULONG_PTR)1;
    CHECK(pCoDeactivateObject(&srv1, &cookie_out) == G_CO_E_OBJNOTCONNECTED && cookie_out == NULL);

    // Push ctx1 and deactivate with unaligned output buffer.
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    unsigned char raw_cookie[10];
    memset(raw_cookie, 0xA5, sizeof(raw_cookie));
    CHECK(pCoDeactivateObject(&srv1, (void **)(raw_cookie + 1)) == G_S_OK);
    CHECK(raw_cookie[0] == 0xA5 && raw_cookie[9] == 0xA5);
    void *cookie = NULL;
    memcpy(&cookie, raw_cookie + 1, sizeof(void *));
    CHECK(cookie != NULL);
    CHECK(srv1.refs == 1);
    CHECK(g_stub.disconnects == 1 && g_stub.server == NULL);

    // Second deactivate fails because srv1 is no longer in CPIDTable.
    cookie_out = (void *)(ULONG_PTR)1;
    CHECK(pCoDeactivateObject(&srv1, &cookie_out) == G_CO_E_OBJNOTCONNECTED && cookie_out == NULL);

    // Verify CIDObject IComObjIdentity / IStdIDObject methods.
    void *id_if = NULL;
    CHECK(call_qi(cookie, &G_IID_IComObjIdentity, &id_if) == G_S_OK && id_if == cookie);
    call_release(id_if);
    void *std_id_if = NULL;
    CHECK(call_qi(cookie, &G_IID_IStdIDObject, &std_id_if) == G_S_OK && std_id_if == cookie);
    call_release(std_id_if);
    void *bad_if = (void *)(ULONG_PTR)1;
    CHECK(call_qi(cookie, &G_IID_TEST_OTHER, &bad_if) == G_E_NOINTERFACE && bad_if == NULL);

    void **cv = *(void ***)cookie;
    CHECK(((fn_IsServer)cv[3])(cookie) != 0);
    CHECK(((fn_IsDeactivated)cv[4])(cookie) != 0);
    CHECK(((fn_GetIdentity)cv[5])(cookie, NULL) == G_E_INVALIDARG);
    void *cur_id = (void *)(ULONG_PTR)1;
    CHECK(((fn_GetIdentity)cv[5])(cookie, &cur_id) == G_CO_E_OBJNOTCONNECTED && cur_id == NULL);

    void *popped = NULL;
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);

    // While deactivated: proxy call fails, custom QI fails, IStdWrapper QI succeeds,
    // wrong-context reactivation fails.
    CHECK(((fn_Ping)(*(void ***)proxy)[3])(proxy) == G_RPC_E_DISCONNECTED);
    void *qi_other = (void *)(ULONG_PTR)1;
    CHECK(call_qi(wrapper, &G_IID_TEST_OTHER, &qi_other) == G_RPC_E_DISCONNECTED && qi_other == NULL);
    void *qi_w = NULL;
    CHECK(call_qi(wrapper, &G_IID_IStdWrapper, &qi_w) == G_S_OK && qi_w == wrapper);
    call_release(qi_w);

    CHECK(pCoReactivateObject(&srv2, cookie) == G_E_FAIL);
    CHECK(pCoPushServiceDomain(ctx2) == G_S_OK);
    CHECK(pCoReactivateObject(&srv2, cookie) == G_E_FAIL);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx2);
    call_release(popped);

    // 4. Duplicate key, failing QI, and successful CoReactivateObject -> proxy rebinds to srv2.
    void *other_wrap = NULL;
    CHECK(pCoCreateObjectInContext(&srv_other, ctx1, &G_IID_IUnknown, &other_wrap) == G_S_OK && other_wrap != NULL);

    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    CHECK(pCoReactivateObject(&srv_other, cookie) == G_E_INVALIDARG);
    CHECK(((fn_IsDeactivated)cv[4])(cookie) != 0);

    srv2.fail_unk_qi = 1;
    CHECK(pCoReactivateObject(&srv2, cookie) == G_E_UNEXPECTED);
    srv2.fail_unk_qi = 0;
    CHECK(((fn_IsDeactivated)cv[4])(cookie) != 0);

    CHECK(pCoReactivateObject(&srv2, cookie) == G_S_OK);
    CHECK(g_stub.connects == 1);
    CHECK(((fn_IsDeactivated)cv[4])(cookie) == 0);
    CHECK(((fn_GetIdentity)cv[5])(cookie, &cur_id) == G_S_OK && cur_id == &srv2);
    call_release(cur_id);
    CHECK(pCoReactivateObject(&srv3, cookie) == G_E_FAIL);

    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);

    // Existing proxy now invokes srv2 in ctx1!
    CHECK(((fn_Ping)(*(void ***)proxy)[3])(proxy) == G_S_OK);
    CHECK(srv1.ping_count == 1 && srv2.ping_count == 1 && srv2.ping_ctx == (ULONG_PTR)ctx1);

    // CoCreateObjectInContext(srv2, ctx1) reuses the exact same wrapper.
    void *w2 = NULL;
    CHECK(pCoCreateObjectInContext(&srv2, ctx1, &G_IID_IUnknown, &w2) == G_S_OK && w2 == wrapper);
    call_release(w2);

    // Second JITA cycle returns same cookie identity; teardown while deactivated zombies cookie.
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *cookie2 = NULL;
    CHECK(pCoDeactivateObject(&srv2, &cookie2) == G_S_OK && cookie2 == cookie);
    CHECK(srv2.refs == 1);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);

    call_release(wrapper);
    call_release(proxy);
    call_release(other_wrap);
    CHECK(srv1.refs == 1 && srv2.refs == 1 && srv_other.refs == 1);

    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    CHECK(pCoReactivateObject(&srv3, cookie) == G_CO_E_OBJNOTCONNECTED);
    cur_id = (void *)(ULONG_PTR)1;
    CHECK(((fn_GetIdentity)cv[5])(cookie, &cur_id) == G_CO_E_OBJNOTCONNECTED && cur_id == NULL);
    CHECK(srv3.refs == 1);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);

    call_release(cookie2);
    call_release(cookie);

    // 5. Secondary interface pointer canonicalization.
    GuestServer dual1, dual2;
    init_server(&dual1);
    init_server(&dual2);
    void *dual_wrap = NULL;
    CHECK(pCoCreateObjectInContext(&dual1.vtbl_ping, ctx1, &G_IID_IUnknown, &dual_wrap) == G_S_OK && dual_wrap != NULL);
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *dual_cookie = NULL;
    CHECK(pCoDeactivateObject(&dual1.vtbl_ping, &dual_cookie) == G_S_OK && dual_cookie != NULL);
    CHECK(dual1.refs == 1);
    CHECK(pCoReactivateObject(&dual2.vtbl_ping, dual_cookie) == G_S_OK);
    void **dcv = *(void ***)dual_cookie;
    CHECK(((fn_GetIdentity)dcv[5])(dual_cookie, &cur_id) == G_S_OK && cur_id == &dual2.vtbl_unk);
    call_release(cur_id);
    call_release(dual_cookie);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);
    call_release(dual_wrap);
    CHECK(dual2.refs == 1);

    // 6. Reentrant nested CoDeactivateObject + IMarshal::DisconnectObject in Release().
    GuestServer reent;
    init_server(&reent);
    void *reent_wrap = NULL;
    CHECK(pCoCreateObjectInContext(&reent, ctx1, &G_IID_IUnknown, &reent_wrap) == G_S_OK && reent_wrap != NULL);
    reent.reenter_disconnect_wrapper = reent_wrap;
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *reent_cookie = NULL;
    CHECK(pCoDeactivateObject(&reent, &reent_cookie) == G_S_OK && reent_cookie != NULL);
    CHECK(reent.reenter_ran == 1 && reent.reenter_deactivate_hr == G_CO_E_OBJNOTCONNECTED);
    CHECK(pCoReactivateObject(&srv3, reent_cookie) == G_CO_E_OBJNOTCONNECTED);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);
    call_release(reent_cookie);
    call_release(reent_wrap);
    CHECK(reent.refs == 1);

    // 7. Cookie ownership, over-release protection, no resurrection, and bad vtable rejection.
    GuestServer own1, own2;
    init_server(&own1);
    init_server(&own2);
    void *own_wrap = NULL;
    CHECK(pCoCreateObjectInContext(&own1, ctx1, &G_IID_IUnknown, &own_wrap) == G_S_OK && own_wrap != NULL);
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *own_cookie = NULL;
    CHECK(pCoDeactivateObject(&own1, &own_cookie) == G_S_OK && own_cookie != NULL);
    CHECK(pCoReactivateObject(&own2, own_cookie) == G_S_OK);
    void **ocv = *(void ***)own_cookie;
    CHECK(call_release(own_cookie) == 0u);
    CHECK(call_release(own_cookie) == 0u);
    CHECK(call_addref(own_cookie) == 0u);
    void *own_qi = (void *)(ULONG_PTR)1;
    CHECK(call_qi(own_cookie, &G_IID_IUnknown, &own_qi) == G_E_INVALIDARG && own_qi == NULL);
    CHECK(((fn_IsServer)ocv[3])(own_cookie) == 0);
    CHECK(((fn_IsDeactivated)ocv[4])(own_cookie) == 0);
    cur_id = (void *)(ULONG_PTR)1;
    CHECK(((fn_GetIdentity)ocv[5])(own_cookie, &cur_id) == G_E_INVALIDARG && cur_id == NULL);
    CHECK(pCoReactivateObject(&own1, own_cookie) == G_E_INVALIDARG);

    // Wrapper's private ownership stays intact: a fresh CoDeactivateObject re-issues the cookie.
    void *own_cookie2 = NULL;
    CHECK(pCoDeactivateObject(&own2, &own_cookie2) == G_S_OK && own_cookie2 == own_cookie);
    CHECK(call_release(own_cookie2) == 0u);
    CHECK(call_release(own_cookie2) == 0u);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);
    call_release(own_wrap);
    CHECK(own1.refs == 1 && own2.refs == 1);

    unsigned char non_exec_buf[16];
    memset(non_exec_buf, 0xC3, sizeof(non_exec_buf));
    void *bad_vtbl[3] = { non_exec_buf, non_exec_buf, non_exec_buf };
    void **bad_obj = bad_vtbl;
    cookie_out = (void *)(ULONG_PTR)1;
    CHECK(pCoDeactivateObject(&bad_obj, &cookie_out) == G_E_INVALIDARG && cookie_out == NULL);
    CHECK(pCoReactivateObject(&own1, &bad_obj) == G_E_INVALIDARG);

    // 8. Reactivation partial-failure rollback (QI failure + Stub::Connect failure)
    //    and mid-callback output page revalidation / ref rollback.
    GuestServer rb1, rb_no_ping, rb2;
    init_server(&rb1);
    init_server(&rb_no_ping);
    rb_no_ping.fail_ping_qi = 1;
    init_server(&rb2);
    void *rb_proxy = NULL;
    CHECK(pCoCreateObjectInContext(&rb1, ctx1, &G_IID_TEST_PING, &rb_proxy) == G_S_OK && rb_proxy != NULL);
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *rb_cookie = NULL;
    CHECK(pCoDeactivateObject(&rb1, &rb_cookie) == G_S_OK && rb_cookie != NULL);
    void **rcv = *(void ***)rb_cookie;

    CHECK(pCoReactivateObject(&rb_no_ping, rb_cookie) == G_E_NOINTERFACE);
    CHECK(rb_no_ping.refs == 1 && ((fn_IsDeactivated)rcv[4])(rb_cookie) != 0);

    g_stub.fail_next_connect = 1;
    CHECK(pCoReactivateObject(&rb2, rb_cookie) == G_E_FAIL);
    CHECK(rb2.refs == 1 && ((fn_IsDeactivated)rcv[4])(rb_cookie) != 0);

    CHECK(pCoReactivateObject(&rb2, rb_cookie) == G_S_OK);
    CHECK(((fn_IsDeactivated)rcv[4])(rb_cookie) == 0);

    // Mid-callback output revalidation (GetIdentity AddRef & CoDeactivateObject Release).
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    LONG rb2_refs_before = rb2.refs;
    rb2.protect_readonly_on_addref = ro_page;
    CHECK(((fn_GetIdentity)rcv[5])(rb_cookie, (void **)ro_page) == G_E_POINTER);
    CHECK(rb2.refs == rb2_refs_before);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READWRITE, &old_prot) != 0);

    call_release(rb_cookie);
    rb2.protect_readonly_on_release = ro_page;
    CHECK(pCoDeactivateObject(&rb2, (void **)ro_page) == G_E_POINTER);
    CHECK(rb2.refs == 1);
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READWRITE, &old_prot) != 0);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);

    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);
    call_release(rb_proxy);
    CHECK(rb1.refs == 1 && rb2.refs == 1);

    // 9. Reentrant DisconnectObject + cookie double-Release inside Stub::Connect.
    GuestServer rc1, rc2;
    init_server(&rc1);
    init_server(&rc2);
    void *rc_proxy = NULL;
    CHECK(pCoCreateObjectInContext(&rc1, ctx1, &G_IID_TEST_PING, &rc_proxy) == G_S_OK && rc_proxy != NULL);
    void *rc_wrap = NULL;
    CHECK(call_qi(rc_proxy, &G_IID_IStdWrapper, &rc_wrap) == G_S_OK && rc_wrap != NULL);
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *rc_cookie = NULL;
    CHECK(pCoDeactivateObject(&rc1, &rc_cookie) == G_S_OK && rc_cookie != NULL);
    g_stub.disconnect_wrapper_on_connect = rc_wrap;
    g_stub.release_cookie_on_connect = rc_cookie;
    CHECK(pCoReactivateObject(&rc2, rc_cookie) == G_CO_E_OBJNOTCONNECTED);
    CHECK(rc2.refs == 1);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);
    call_release(rc_wrap);
    call_release(rc_proxy);
    CHECK(rc1.refs == 1 && rc2.refs == 1);

    // 10. Apartment teardown zombies surviving cookies cleanly.
    GuestServer apt_srv;
    init_server(&apt_srv);
    void *apt_wrap = NULL;
    CHECK(pCoCreateObjectInContext(&apt_srv, ctx1, &G_IID_IUnknown, &apt_wrap) == G_S_OK && apt_wrap != NULL);
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *apt_cookie = NULL;
    CHECK(pCoDeactivateObject(&apt_srv, &apt_cookie) == G_S_OK && apt_cookie != NULL);
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);

    CHECK(pCoRevokeClassObject(reg_cookie) == G_S_OK);
    call_release(ctx2);
    call_release(ctx1);
    pCoUninitialize();
    CHECK(psf.refs == 1);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(pCoReactivateObject(&srv3, apt_cookie) == G_CO_E_OBJNOTCONNECTED);
    void **acv = *(void ***)apt_cookie;
    cur_id = (void *)(ULONG_PTR)1;
    CHECK(((fn_GetIdentity)acv[5])(apt_cookie, &cur_id) == G_CO_E_OBJNOTCONNECTED && cur_id == NULL);
    call_release(apt_cookie);
    call_release(apt_wrap);
    CHECK(apt_srv.refs == 1);
    pCoUninitialize();

    CHECK(FreeLibrary(combase) == TRUE);
    puts("PASS zero_light187");
    return 0;
}
