// Dynamic Win64 guest test for verified guest-local combase.dll
// DcomChannelSetHResult + CCtxCall lifetime + CRpcCall::GetServerHR consumer
// replacing Wine 12 stub entry in db/wine12_exports.tsv:
//   - DcomChannelSetHResult (Win10 10240 #273 RVA 0xb7b10;
//     Win11 22621 #361 RVA 0x1cefc0 -> 0x39ff0 / PrivSetServerHRESULTInTLS 0x1d3100;
//     Win11 26100 #362 RVA 0x1745b0 -> 0x5f900)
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
#define G_CALLSOURCE_CROSSCTX           1u

#define G_CTXTYPE_CALL                  0x0001u
#define G_CTXTYPE_ENTER                 0x0002u
#define G_CTXTYPE_LEAVE                 0x0004u
#define G_CTXTYPE_RETURN                0x0008u

#define G_CALLTYPE_SYNCCALL             1u
#define G_CALLTYPE_SYNCENTER            2u
#define G_CALLTYPE_SYNCLEAVE            3u
#define G_CALLTYPE_SYNCRETURN           4u

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_S_FALSE                       ((HRESULT)0x00000001L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_ABORT                       ((HRESULT)0x80004004L)
#define G_E_FAIL                        ((HRESULT)0x80004005L)
#define G_E_INVALIDARG                  ((HRESULT)0x80070057L)
#define G_CO_E_NOTINITIALIZED           ((HRESULT)0x800401F0L)
#define G_RPC_E_DISCONNECTED            ((HRESULT)0x80010108L)
#define G_RPC_E_CALL_COMPLETE           ((HRESULT)0x80010117L)

#define HR_CUSTOM_DIRECT                ((HRESULT)0x80047211L)
#define HR_CUSTOM_TLS                   ((HRESULT)0x80047212L)
#define HR_CUSTOM_OVERWRITE             ((HRESULT)0x80047213L)
#define HR_CUSTOM_REPLY                 ((HRESULT)0x80047214L)
#define HR_CUSTOM_NULLIFY               ((HRESULT)0x80047215L)
#define HR_CUSTOM_OUTER                 ((HRESULT)0x80047216L)
#define HR_CUSTOM_INNER                 ((HRESULT)0x80047217L)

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
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef HRESULT (WINAPI *fn_CoRegisterPSClsid)(const GUID *, const GUID *);
typedef HRESULT (WINAPI *fn_CoPushServiceDomain)(void *);
typedef HRESULT (WINAPI *fn_CoPopServiceDomain)(void **);
typedef HRESULT (WINAPI *fn_CoCreateObjectInContext)(void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_DcomChannelSetHResult)(void *, ULONG *, HRESULT);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG (WINAPI *fn_AddRef)(void *);
typedef ULONG (WINAPI *fn_Release)(void *);
typedef HRESULT (WINAPI *fn_SetProperty)(void *, const GUID *, DWORD, void *);
typedef HRESULT (WINAPI *fn_Freeze)(void *);
typedef HRESULT (WINAPI *fn_AddPolicy)(void *, DWORD, const GUID *, void *);
typedef HRESULT (WINAPI *fn_GetBuffer)(void *, GRpcOleMessage *, const GUID *);
typedef HRESULT (WINAPI *fn_SendReceive)(void *, GRpcOleMessage *, DWORD *);
typedef HRESULT (WINAPI *fn_FreeBuffer)(void *, GRpcOleMessage *);
typedef HRESULT (WINAPI *fn_InvokeProxy)(void *);
typedef HRESULT (WINAPI *fn_GetCallInfo)(void *, const void **, GUID *, DWORD *, HRESULT *);
typedef HRESULT (WINAPI *fn_Nullify)(void *, HRESULT);
typedef HRESULT (WINAPI *fn_GetServerHR)(void *, HRESULT *);
typedef HRESULT (WINAPI *fn_GetRpcOleMessage)(void *, GRpcOleMessage **);
typedef HRESULT (WINAPI *fn_GetCallSource)(void *, DWORD *);

static const GUID G_CLSID_ObjectContext = {
    0x00000335u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPolicy = {
    0x000001C2u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPolicyMaker = {
    0x000001C4u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IRpcCall = {
    0x000001C5u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IObjContext = {
    0x000001C6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_ICall = {
    0x000001D6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_ICallInfo = {
    0x000001DCu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IPSFactoryBuffer = {
    0xD5F569D0u, 0x593Bu, 0x101Au, {0xB5, 0x69, 0x08, 0x00, 0x2B, 0x2D, 0xBF, 0x7A}
};
static const GUID G_IID_DCOM207 = {
    0x20700001u, 0x2222u, 0x4333u, {0x81, 0x20, 0x07, 0x01, 0x02, 0x03, 0x04, 0x05}
};
static const GUID G_CLSID_DCOM207_PS = {
    0x20700002u, 0x2222u, 0x4333u, {0x81, 0x20, 0x07, 0x01, 0x02, 0x03, 0x04, 0x06}
};
static const GUID G_POLICY_DCOM207 = {
    0x20700003u, 0x2222u, 0x4333u, {0x81, 0x20, 0x07, 0x01, 0x02, 0x03, 0x04, 0x07}
};

static fn_DcomChannelSetHResult g_pDcomChannelSetHResult = NULL;
static fn_CoUninitialize g_pCoUninitialize = NULL;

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
// Policy event trace & guest IPolicyMaker / IPolicy consumer
// ---------------------------------------------------------------------------

typedef struct EventRecord {
    DWORD kind;
    HRESULT server_hr;
} EventRecord;

typedef struct PolicyState {
    EventRecord events[32];
    int event_count;
    int call_info_ok;
    int rpc_msg_ok;
    int call_source_ok;
    int ro_getserverhr_ok;
    int null_getserverhr_ok;
    int unaligned_ok;
    int probe_return_tls;
    HRESULT return_tls_hr;
    HRESULT return_stale_hr;
    int enable_nullify;
    HRESULT nullify_trigger_hr;
    void *retained_call;
    void *saved_server_tok;
    void *ro_page;
} PolicyState;

static PolicyState g_pol_state;

typedef struct GuestPolicy {
    void **vtbl_maker;
    void **vtbl_policy;
    volatile LONG refs;
} GuestPolicy;

static GuestPolicy *gp_from_pol(void *p) {
    return (GuestPolicy *)((char *)p - offsetof(GuestPolicy, vtbl_policy));
}

static HRESULT WINAPI gp_maker_qi(void *self, const GUID *riid, void **ppv) {
    GuestPolicy *gp = (GuestPolicy *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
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

static HRESULT WINAPI gp_maker_noop(void *self, void *ps, void *client_ctx, void *server_ctx) {
    (void)self;
    (void)ps;
    (void)client_ctx;
    (void)server_ctx;
    return G_S_OK;
}

static HRESULT WINAPI gp_maker_add_server(void *self, void *ps, void *client_ctx, void *server_ctx) {
    GuestPolicy *gp = (GuestPolicy *)self;
    (void)client_ctx;
    (void)server_ctx;
    void **psv = *(void ***)ps;
    DWORD events = G_CTXTYPE_CALL | G_CTXTYPE_ENTER | G_CTXTYPE_LEAVE | G_CTXTYPE_RETURN;
    return ((fn_AddPolicy)psv[3])(ps, events, &G_POLICY_DCOM207, &gp->vtbl_policy);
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

static HRESULT gp_handle_event(DWORD kind, void *pCall) {
    void *icall = NULL;
    if (call_qi(pCall, &G_IID_ICall, &icall) != G_S_OK || icall != pCall) {
        return G_E_FAIL;
    }
    void **cv = *(void ***)icall;

    // NULL phr -> S_OK.
    if (((fn_GetServerHR)cv[5])(icall, NULL) == G_S_OK) {
        g_pol_state.null_getserverhr_ok = 1;
    }

    // Unaligned GetServerHR write with surrounding guard bytes.
    unsigned char raw_hr[6];
    memset(raw_hr, 0xAA, sizeof(raw_hr));
    if (((fn_GetServerHR)cv[5])(icall, (HRESULT *)(raw_hr + 1)) == G_S_OK &&
        raw_hr[0] == 0xAA && raw_hr[5] == 0xAA) {
        g_pol_state.unaligned_ok = 1;
    }
    HRESULT got_hr = 0;
    memcpy(&got_hr, raw_hr + 1, sizeof(HRESULT));

    if (kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.ro_page != NULL) {
        if (((fn_GetServerHR)cv[5])(icall, (HRESULT *)g_pol_state.ro_page) == G_E_POINTER) {
            g_pol_state.ro_getserverhr_ok = 1;
        }
    }

    // Secondary IRpcCall -> GetRpcOleMessage.
    void *irpc = NULL;
    GRpcOleMessage *pMsg = NULL;
    if (call_qi(pCall, &G_IID_IRpcCall, &irpc) == G_S_OK && irpc != NULL) {
        void **rv = *(void ***)irpc;
        if (((fn_GetRpcOleMessage)rv[3])(irpc, &pMsg) == G_S_OK && pMsg != NULL) {
            g_pol_state.rpc_msg_ok = 1;
        }
        call_release(irpc);
    }

    // Secondary ICallInfo -> GetCallSource.
    void *iinfo = NULL;
    DWORD call_src = 0;
    if (call_qi(pCall, &G_IID_ICallInfo, &iinfo) == G_S_OK && iinfo != NULL) {
        void **iv = *(void ***)iinfo;
        if (((fn_GetCallSource)iv[3])(iinfo, &call_src) == G_S_OK &&
            call_src == G_CALLSOURCE_CROSSCTX) {
            g_pol_state.call_source_ok = 1;
        }
        call_release(iinfo);
    }

    // Primary ICall::GetCallInfo.
    const void *ident = NULL;
    GUID iid;
    memset(&iid, 0, sizeof(iid));
    DWORD method = 0;
    HRESULT call_hr = (HRESULT)0x12345678L;
    if (((fn_GetCallInfo)cv[3])(icall, &ident, &iid, &method, &call_hr) == G_S_OK) {
        if (ident != NULL && guid_eq(&iid, &G_IID_DCOM207) && method == 3u && call_hr == G_S_OK) {
            g_pol_state.call_info_ok = 1;
        }
    }

    if (g_pol_state.event_count < 32) {
        g_pol_state.events[g_pol_state.event_count].kind = kind;
        g_pol_state.events[g_pol_state.event_count].server_hr = got_hr;
        g_pol_state.event_count++;
    }

    if (kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.retained_call == NULL && pMsg != NULL) {
        call_addref(pCall);
        g_pol_state.retained_call = pCall;
    }

    if (kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.enable_nullify &&
        got_hr == g_pol_state.nullify_trigger_hr) {
        ((fn_Nullify)cv[4])(icall, G_E_ABORT);
    }

    if (kind == G_CALLTYPE_SYNCRETURN && g_pol_state.probe_return_tls &&
        g_pol_state.saved_server_tok != NULL) {
        g_pol_state.return_tls_hr = g_pDcomChannelSetHResult(NULL, NULL, G_E_FAIL);
        void *stale = g_pol_state.saved_server_tok;
        g_pol_state.return_stale_hr = g_pDcomChannelSetHResult(&stale, NULL, G_E_FAIL);
    }

    call_release(icall);
    return G_S_OK;
}

static HRESULT WINAPI gp_pol_call(void *self, void *pCall) {
    (void)self;
    return gp_handle_event(G_CALLTYPE_SYNCCALL, pCall);
}
static HRESULT WINAPI gp_pol_enter(void *self, void *pCall) {
    (void)self;
    return gp_handle_event(G_CALLTYPE_SYNCENTER, pCall);
}
static HRESULT WINAPI gp_pol_leave(void *self, void *pCall) {
    (void)self;
    return gp_handle_event(G_CALLTYPE_SYNCLEAVE, pCall);
}
static HRESULT WINAPI gp_pol_return(void *self, void *pCall) {
    (void)self;
    return gp_handle_event(G_CALLTYPE_SYNCRETURN, pCall);
}

static void *g_gp_maker_vtbl[6] = {
    (void *)gp_maker_qi,
    (void *)gp_maker_addref,
    (void *)gp_maker_release,
    (void *)gp_maker_noop,
    (void *)gp_maker_noop,
    (void *)gp_maker_add_server
};

static void *g_gp_pol_vtbl[7] = {
    (void *)gp_pol_qi,
    (void *)gp_pol_addref,
    (void *)gp_pol_release,
    (void *)gp_pol_call,
    (void *)gp_pol_enter,
    (void *)gp_pol_leave,
    (void *)gp_pol_return
};

// ---------------------------------------------------------------------------
// Guest server + Proxy/Stub/Channel factory exercising DcomChannelSetHResult
// ---------------------------------------------------------------------------

typedef struct GuestServer {
    void **vtbl;
    volatile LONG refs;
} GuestServer;

static HRESULT WINAPI srv_qi(void *self, const GUID *riid, void **ppv) {
    GuestServer *s = (GuestServer *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
    if (guid_eq(riid, &G_IID_IUnknown) || guid_eq(riid, &G_IID_DCOM207)) {
        InterlockedIncrement(&s->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI srv_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestServer *)self)->refs);
}

static ULONG WINAPI srv_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestServer *)self)->refs);
}

static void *g_srv_vtbl[3] = {
    (void *)srv_qi,
    (void *)srv_addref,
    (void *)srv_release
};

enum StubMode {
    STUB_NOOP = 0,
    STUB_DIRECT = 1,
    STUB_TLS = 2,
    STUB_TLS_OVERWRITE = 3,
    STUB_REPLY_GETBUFFER = 4,
    STUB_NESTED = 5,
    STUB_PROTECT_MSG_RO = 6,
    STUB_UNINIT = 7
};

typedef struct StubCtrl {
    int mode;
    HRESULT hr1;
    HRESULT hr2;
    void *inner_proxy;
    void *protect_page;
    void *last_server_tok;
    int invoke_checks_ok;
    HRESULT uninit_tls_after;
    HRESULT uninit_direct_after;
} StubCtrl;

static StubCtrl g_stub_ctrl;

typedef struct GuestProxy {
    void **vtbl_buf;
    void **vtbl_iface;
    volatile LONG refs;
    void *outer;
    void *channel;
    void *last_client_tok;
    void *custom_msg_page;
    int pre_send_write;
    HRESULT pre_send_hr;
    int expect_uninit;
    int proxy_checks_ok;
} GuestProxy;

static GuestProxy *g_proxies[4];
static int g_proxy_count = 0;

static GuestProxy *gproxy_from_iface(void *p) {
    return (GuestProxy *)((char *)p - offsetof(GuestProxy, vtbl_iface));
}

static HRESULT WINAPI gpb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&((GuestProxy *)self)->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gpb_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestProxy *)self)->refs);
}

static ULONG WINAPI gpb_release(void *self) {
    GuestProxy *p = (GuestProxy *)self;
    LONG rem = InterlockedDecrement(&p->refs);
    if (rem == 0) {
        if (p->channel != NULL) {
            void *ch = p->channel;
            p->channel = NULL;
            call_release(ch);
        }
        HeapFree(GetProcessHeap(), 0, p);
    }
    return (ULONG)rem;
}

static HRESULT WINAPI gpb_connect(void *self, void *ch) {
    GuestProxy *p = (GuestProxy *)self;
    call_addref(ch);
    if (p->channel != NULL) {
        call_release(p->channel);
    }
    p->channel = ch;
    return G_S_OK;
}

static void WINAPI gpb_disconnect(void *self) {
    GuestProxy *p = (GuestProxy *)self;
    if (p->channel != NULL) {
        void *ch = p->channel;
        p->channel = NULL;
        call_release(ch);
    }
}

static HRESULT WINAPI gpi_qi(void *self, const GUID *riid, void **ppv) {
    return call_qi(gproxy_from_iface(self)->outer, riid, ppv);
}

static ULONG WINAPI gpi_addref(void *self) {
    return call_addref(gproxy_from_iface(self)->outer);
}

static ULONG WINAPI gpi_release(void *self) {
    return call_release(gproxy_from_iface(self)->outer);
}

static HRESULT WINAPI gpi_invoke(void *self) {
    GuestProxy *p = gproxy_from_iface(self);
    if (p->channel == NULL) return G_RPC_E_DISCONNECTED;
    void *channel = p->channel;
    void **chv = *(void ***)channel;

    GRpcOleMessage stack_msg;
    memset(&stack_msg, 0, sizeof(stack_msg));
    stack_msg.cbBuffer = 16;
    stack_msg.iMethod = 3;

    GRpcOleMessage *msg = &stack_msg;
    if (p->custom_msg_page != NULL) {
        msg = (GRpcOleMessage *)p->custom_msg_page;
        *msg = stack_msg;
    }

    HRESULT hr = ((fn_GetBuffer)chv[3])(p->channel, msg, &G_IID_DCOM207);
    if (hr < 0) return hr;
    void *client_tok = msg->reserved1;
    p->last_client_tok = client_tok;
    p->proxy_checks_ok = (client_tok != NULL) ? 1 : 0;

    if (p->pre_send_write) {
        p->pre_send_write = 0;
        if (g_pDcomChannelSetHResult(&msg->reserved1, NULL, p->pre_send_hr) != G_S_OK) {
            p->proxy_checks_ok = 0;
        }
    }

    DWORD status = 0;
    call_addref(channel);
    hr = ((fn_SendReceive)chv[4])(channel, msg, &status);
    if (p->custom_msg_page == NULL) {
        if (msg->reserved1 != client_tok) {
            p->proxy_checks_ok = 0;
        }
        if (((fn_FreeBuffer)chv[5])(channel, msg) != G_S_OK) {
            p->proxy_checks_ok = 0;
        }
        if (!p->expect_uninit && msg->reserved1 != NULL) {
            p->proxy_checks_ok = 0;
        }
    }
    call_release(channel);
    return hr;
}

static void *g_gpb_vtbl[5] = {
    (void *)gpb_qi,
    (void *)gpb_addref,
    (void *)gpb_release,
    (void *)gpb_connect,
    (void *)gpb_disconnect
};

static void *g_gpi_vtbl[4] = {
    (void *)gpi_qi,
    (void *)gpi_addref,
    (void *)gpi_release,
    (void *)gpi_invoke
};

typedef struct GuestStub {
    void **vtbl;
    volatile LONG refs;
} GuestStub;

static HRESULT WINAPI gsb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUnknown)) {
        InterlockedIncrement(&((GuestStub *)self)->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gsb_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestStub *)self)->refs);
}

static ULONG WINAPI gsb_release(void *self) {
    GuestStub *s = (GuestStub *)self;
    LONG rem = InterlockedDecrement(&s->refs);
    if (rem == 0) {
        HeapFree(GetProcessHeap(), 0, s);
    }
    return (ULONG)rem;
}

static HRESULT WINAPI gsb_connect(void *self, void *unk) {
    (void)self;
    (void)unk;
    return G_S_OK;
}

static void WINAPI gsb_disconnect(void *self) {
    (void)self;
}

static ULONG_PTR WINAPI gsb_noop(void *self) {
    (void)self;
    return 0;
}

static HRESULT WINAPI gsb_invoke(void *self, GRpcOleMessage *pMsg, void *pCh) {
    (void)self;
    void *srv_tok = pMsg->reserved1;
    g_stub_ctrl.last_server_tok = srv_tok;
    g_pol_state.saved_server_tok = srv_tok;
    g_stub_ctrl.invoke_checks_ok = (srv_tok != NULL) ? 1 : 0;

    switch (g_stub_ctrl.mode) {
    case STUB_NOOP:
        return G_S_OK;
    case STUB_DIRECT: {
        // Unaligned handle copy + non-null pulReserved (ignored on direct path)
        // followed by S_OK (must NOT clobber CCtxCall+0x7c).
        unsigned char raw_slot[sizeof(void *) + 2];
        memset(raw_slot, 0x55, sizeof(raw_slot));
        memcpy(raw_slot + 1, &srv_tok, sizeof(void *));
        ULONG ignored_ul = 0xDEADBEEFu;
        HRESULT r1 = g_pDcomChannelSetHResult(raw_slot + 1, &ignored_ul, g_stub_ctrl.hr1);
        HRESULT r2 = g_pDcomChannelSetHResult(&pMsg->reserved1, NULL, G_S_OK);
        if (r1 != G_S_OK || r2 != G_S_OK ||
            raw_slot[0] != 0x55 || raw_slot[sizeof(void *) + 1] != 0x55) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    case STUB_TLS: {
        HRESULT r1 = g_pDcomChannelSetHResult(NULL, NULL, g_stub_ctrl.hr1);
        HRESULT r2 = g_pDcomChannelSetHResult(NULL, NULL, G_S_OK);
        if (r1 != G_S_OK || r2 != G_S_OK) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    case STUB_TLS_OVERWRITE: {
        HRESULT r1 = g_pDcomChannelSetHResult(NULL, NULL, g_stub_ctrl.hr1);
        HRESULT r2 = g_pDcomChannelSetHResult(NULL, NULL, g_stub_ctrl.hr2);
        if (r1 != G_S_OK || r2 != G_S_OK) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    case STUB_REPLY_GETBUFFER: {
        void **chv = *(void ***)pCh;
        pMsg->cbBuffer = 24;
        HRESULT gb = ((fn_GetBuffer)chv[3])(pCh, pMsg, &G_IID_DCOM207);
        HRESULT sh = g_pDcomChannelSetHResult(&pMsg->reserved1, NULL, g_stub_ctrl.hr1);
        if (gb != G_S_OK || pMsg->reserved1 != srv_tok || sh != G_S_OK) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    case STUB_NESTED: {
        HRESULT r1 = g_pDcomChannelSetHResult(NULL, NULL, g_stub_ctrl.hr1);
        g_stub_ctrl.mode = STUB_TLS;
        g_stub_ctrl.hr1 = g_stub_ctrl.hr2;
        void **ipv = *(void ***)g_stub_ctrl.inner_proxy;
        HRESULT inner_hr = ((fn_InvokeProxy)ipv[3])(g_stub_ctrl.inner_proxy);
        if (r1 != G_S_OK || inner_hr != G_S_OK) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    case STUB_PROTECT_MSG_RO: {
        HRESULT r1 = g_pDcomChannelSetHResult(NULL, NULL, g_stub_ctrl.hr1);
        DWORD old_prot = 0;
        if (r1 != G_S_OK ||
            !VirtualProtect(g_stub_ctrl.protect_page, 4096, PAGE_READONLY, &old_prot)) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    case STUB_UNINIT: {
        HRESULT r1 = g_pDcomChannelSetHResult(NULL, NULL, g_stub_ctrl.hr1);
        g_pCoUninitialize();
        g_stub_ctrl.uninit_tls_after = g_pDcomChannelSetHResult(NULL, NULL, G_E_FAIL);
        void *stale = srv_tok;
        g_stub_ctrl.uninit_direct_after = g_pDcomChannelSetHResult(&stale, NULL, G_E_FAIL);
        if (r1 != G_S_OK) {
            g_stub_ctrl.invoke_checks_ok = 0;
        }
        return G_S_OK;
    }
    default:
        return G_E_FAIL;
    }
}

static void *g_gsb_vtbl[10] = {
    (void *)gsb_qi,
    (void *)gsb_addref,
    (void *)gsb_release,
    (void *)gsb_connect,
    (void *)gsb_disconnect,
    (void *)gsb_invoke,
    (void *)gsb_noop,
    (void *)gsb_noop,
    (void *)gsb_noop,
    (void *)gsb_noop
};

typedef struct GuestPsFactory {
    void **vtbl;
    volatile LONG refs;
} GuestPsFactory;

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

static HRESULT WINAPI gpsf_create_proxy(
    void *self,
    void *pUnkOuter,
    const GUID *riid,
    void **ppProxy,
    void **ppv
) {
    (void)self;
    if (!guid_eq(riid, &G_IID_DCOM207)) return G_E_NOINTERFACE;
    GuestProxy *p = (GuestProxy *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*p));
    if (!p) return (HRESULT)0x8007000EL;
    p->vtbl_buf = g_gpb_vtbl;
    p->vtbl_iface = g_gpi_vtbl;
    p->refs = 1;
    p->outer = pUnkOuter;
    call_addref(pUnkOuter);
    if (g_proxy_count < 4) {
        g_proxies[g_proxy_count++] = p;
    }
    *ppProxy = &p->vtbl_buf;
    *ppv = &p->vtbl_iface;
    return G_S_OK;
}

static HRESULT WINAPI gpsf_create_stub(
    void *self,
    const GUID *riid,
    void *pUnkServer,
    void **ppStub
) {
    (void)self;
    (void)pUnkServer;
    if (!guid_eq(riid, &G_IID_DCOM207)) return G_E_NOINTERFACE;
    GuestStub *s = (GuestStub *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*s));
    if (!s) return (HRESULT)0x8007000EL;
    s->vtbl = g_gsb_vtbl;
    s->refs = 1;
    *ppStub = s;
    return G_S_OK;
}

static void *g_gpsf_vtbl[5] = {
    (void *)gpsf_qi,
    (void *)gpsf_addref,
    (void *)gpsf_release,
    (void *)gpsf_create_proxy,
    (void *)gpsf_create_stub
};

static void reset_events(void) {
    g_pol_state.event_count = 0;
}

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase != NULL);

    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoCreateInstance, CoCreateInstance);
    GET(combase, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(combase, fn_CoRevokeClassObject, CoRevokeClassObject);
    GET(combase, fn_CoRegisterPSClsid, CoRegisterPSClsid);
    GET(combase, fn_CoPushServiceDomain, CoPushServiceDomain);
    GET(combase, fn_CoPopServiceDomain, CoPopServiceDomain);
    GET(combase, fn_CoCreateObjectInContext, CoCreateObjectInContext);
    GET(combase, fn_DcomChannelSetHResult, DcomChannelSetHResult);
    g_pDcomChannelSetHResult = pDcomChannelSetHResult;
    g_pCoUninitialize = pCoUninitialize;

    // 1. Pre-initialization negative & no-op contracts (PrivSetServerHRESULTInTLS + direct).
    ULONG dummy_ul = 0;
    void *null_slot = NULL;
    void *forged_slot = (void *)(ULONG_PTR)0x0000123456780008ULL;
    void *unreadable = VirtualAlloc(NULL, 4096, MEM_RESERVE, PAGE_NOACCESS);
    CHECK(unreadable != NULL);

    CHECK(pDcomChannelSetHResult(NULL, &dummy_ul, G_S_OK) == G_E_INVALIDARG);
    CHECK(pDcomChannelSetHResult(NULL, &dummy_ul, G_E_FAIL) == G_E_INVALIDARG);
    CHECK(pDcomChannelSetHResult(NULL, NULL, G_S_OK) == G_S_OK);
    CHECK(pDcomChannelSetHResult(NULL, NULL, G_E_FAIL) == G_CO_E_NOTINITIALIZED);

    CHECK(pDcomChannelSetHResult(unreadable, NULL, G_E_FAIL) == G_E_POINTER);
    CHECK(pDcomChannelSetHResult(&null_slot, NULL, G_E_FAIL) == G_S_OK);
    CHECK(pDcomChannelSetHResult(&forged_slot, NULL, G_S_OK) == G_S_OK);
    CHECK(pDcomChannelSetHResult(&forged_slot, NULL, G_E_FAIL) == G_E_INVALIDARG);
    CHECK(VirtualFree(unreadable, 0, MEM_RELEASE) != 0);

    // 2. Post-initialization with no active server call -> RPC_E_CALL_COMPLETE.
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(pDcomChannelSetHResult(NULL, &dummy_ul, G_S_OK) == G_E_INVALIDARG);
    CHECK(pDcomChannelSetHResult(NULL, NULL, G_S_OK) == G_S_OK);
    CHECK(pDcomChannelSetHResult(NULL, NULL, G_E_FAIL) == G_RPC_E_CALL_COMPLETE);
    CHECK(pDcomChannelSetHResult(NULL, NULL, G_S_FALSE) == G_RPC_E_CALL_COMPLETE);

    // 3. Set up two frozen contexts with IPolicyMaker/IPolicy + custom IPSFactoryBuffer.
    memset(&g_pol_state, 0, sizeof(g_pol_state));
    memset(&g_stub_ctrl, 0, sizeof(g_stub_ctrl));
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);
    g_pol_state.ro_page = ro_page;

    GuestPolicy policy;
    policy.vtbl_maker = g_gp_maker_vtbl;
    policy.vtbl_policy = g_gp_pol_vtbl;
    policy.refs = 1;

    void *ctx1 = NULL;
    void *ctx2 = NULL;
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx1) == G_S_OK && ctx1 != NULL);
    CHECK(pCoCreateInstance(&G_CLSID_ObjectContext, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IObjContext, &ctx2) == G_S_OK && ctx2 != NULL);
    CHECK(((fn_SetProperty)(*(void ***)ctx1)[3])(ctx1, &G_POLICY_DCOM207, 0u, &policy.vtbl_maker) == G_S_OK);
    CHECK(((fn_SetProperty)(*(void ***)ctx2)[3])(ctx2, &G_POLICY_DCOM207, 0u, &policy.vtbl_maker) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx1)[7])(ctx1) == G_S_OK);
    CHECK(((fn_Freeze)(*(void ***)ctx2)[7])(ctx2) == G_S_OK);

    GuestPsFactory psf;
    psf.vtbl = g_gpsf_vtbl;
    psf.refs = 1;
    DWORD reg_cookie = 0;
    CHECK(pCoRegisterClassObject(&G_CLSID_DCOM207_PS, &psf, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &reg_cookie) == G_S_OK);
    CHECK(pCoRegisterPSClsid(&G_IID_DCOM207, &G_CLSID_DCOM207_PS) == G_S_OK);

    GuestServer srv1 = { g_srv_vtbl, 1 };
    GuestServer srv2 = { g_srv_vtbl, 1 };

    void *proxy1 = NULL;
    CHECK(pCoCreateObjectInContext(&srv1, ctx1, &G_IID_DCOM207, &proxy1) == G_S_OK && proxy1 != NULL);
    CHECK(g_proxy_count >= 1);
    GuestProxy *gp1 = g_proxies[0];

    // 4. Baseline channel call (no DcomChannelSetHResult): GetServerHR == S_OK,
    //    CRpcCall ICall/IRpcCall/ICallInfo populated, server call retired before SYNCRETURN.
    reset_events();
    g_pol_state.probe_return_tls = 1;
    g_stub_ctrl.mode = STUB_NOOP;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    g_pol_state.probe_return_tls = 0;
    CHECK(gp1->proxy_checks_ok == 1 && g_stub_ctrl.invoke_checks_ok == 1);
    CHECK(g_pol_state.event_count == 4);
    CHECK(g_pol_state.events[0].kind == G_CALLTYPE_SYNCCALL && g_pol_state.events[0].server_hr == G_S_OK);
    CHECK(g_pol_state.events[1].kind == G_CALLTYPE_SYNCENTER && g_pol_state.events[1].server_hr == G_S_OK);
    CHECK(g_pol_state.events[2].kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.events[2].server_hr == G_S_OK);
    CHECK(g_pol_state.events[3].kind == G_CALLTYPE_SYNCRETURN && g_pol_state.events[3].server_hr == G_S_OK);
    CHECK(g_pol_state.call_info_ok == 1);
    CHECK(g_pol_state.rpc_msg_ok == 1);
    CHECK(g_pol_state.call_source_ok == 1);
    CHECK(g_pol_state.null_getserverhr_ok == 1);
    CHECK(g_pol_state.unaligned_ok == 1);
    CHECK(g_pol_state.ro_getserverhr_ok == 1);
    CHECK(g_pol_state.return_tls_hr == G_RPC_E_CALL_COMPLETE);
    CHECK(g_pol_state.return_stale_hr == G_E_INVALIDARG);

    // Retained CRpcCall after SendReceive must detach RPCOLEMESSAGE* -> returns NULL.
    CHECK(g_pol_state.retained_call != NULL);
    {
        void *irpc = NULL;
        CHECK(call_qi(g_pol_state.retained_call, &G_IID_IRpcCall, &irpc) == G_S_OK && irpc != NULL);
        GRpcOleMessage *detached = (GRpcOleMessage *)(ULONG_PTR)1;
        CHECK(((fn_GetRpcOleMessage)(*(void ***)irpc)[3])(irpc, &detached) == G_S_OK && detached == NULL);
        call_release(irpc);
        call_release(g_pol_state.retained_call);
        g_pol_state.retained_call = NULL;
    }

    // 5. Direct handle path (&pMsg->reserved1 unaligned, ignored pulReserved, S_OK no-clobber,
    //    and pre-SendReceive write to client reserved1 must not leak into server CCtxCall).
    reset_events();
    gp1->pre_send_write = 1;
    gp1->pre_send_hr = G_E_FAIL;
    g_stub_ctrl.mode = STUB_DIRECT;
    g_stub_ctrl.hr1 = HR_CUSTOM_DIRECT;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(gp1->proxy_checks_ok == 1 && g_stub_ctrl.invoke_checks_ok == 1);
    CHECK(g_pol_state.event_count == 4);
    CHECK(g_pol_state.events[0].server_hr == G_S_OK);
    CHECK(g_pol_state.events[1].server_hr == G_S_OK);
    CHECK(g_pol_state.events[2].kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.events[2].server_hr == HR_CUSTOM_DIRECT);
    CHECK(g_pol_state.events[3].kind == G_CALLTYPE_SYNCRETURN && g_pol_state.events[3].server_hr == HR_CUSTOM_DIRECT);
    CHECK(g_stub_ctrl.last_server_tok != gp1->last_client_tok);
    {
        void *stale_srv = g_stub_ctrl.last_server_tok;
        void *stale_cli = gp1->last_client_tok;
        CHECK(pDcomChannelSetHResult(&stale_srv, NULL, G_E_FAIL) == G_E_INVALIDARG);
        CHECK(pDcomChannelSetHResult(&stale_cli, NULL, G_E_FAIL) == G_E_INVALIDARG);
    }

    // 6. TLS path (PrivSetServerHRESULTInTLS): custom error, positive S_FALSE, and overwrite.
    reset_events();
    g_stub_ctrl.mode = STUB_TLS;
    g_stub_ctrl.hr1 = HR_CUSTOM_TLS;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1 && g_pol_state.event_count == 4);
    CHECK(g_pol_state.events[2].server_hr == HR_CUSTOM_TLS);
    CHECK(g_pol_state.events[3].server_hr == HR_CUSTOM_TLS);

    reset_events();
    g_stub_ctrl.mode = STUB_TLS;
    g_stub_ctrl.hr1 = G_S_FALSE;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1 && g_pol_state.event_count == 4);
    CHECK(g_pol_state.events[2].server_hr == G_S_FALSE);
    CHECK(g_pol_state.events[3].server_hr == G_S_FALSE);

    reset_events();
    g_stub_ctrl.mode = STUB_TLS_OVERWRITE;
    g_stub_ctrl.hr1 = HR_CUSTOM_TLS;
    g_stub_ctrl.hr2 = HR_CUSTOM_OVERWRITE;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1 && g_pol_state.event_count == 4);
    CHECK(g_pol_state.events[2].server_hr == HR_CUSTOM_OVERWRITE);
    CHECK(g_pol_state.events[3].server_hr == HR_CUSTOM_OVERWRITE);

    // 7. Server-side reply GetBuffer inside Stub::Invoke preserves server CCtxCall.
    reset_events();
    g_stub_ctrl.mode = STUB_REPLY_GETBUFFER;
    g_stub_ctrl.hr1 = HR_CUSTOM_REPLY;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1 && g_pol_state.event_count == 4);
    CHECK(g_pol_state.events[2].server_hr == HR_CUSTOM_REPLY);
    CHECK(g_pol_state.events[3].server_hr == HR_CUSTOM_REPLY);

    // 8. Policy consumer acts on GetServerHR via ICall::Nullify(E_ABORT).
    reset_events();
    g_pol_state.enable_nullify = 1;
    g_pol_state.nullify_trigger_hr = HR_CUSTOM_NULLIFY;
    g_stub_ctrl.mode = STUB_DIRECT;
    g_stub_ctrl.hr1 = HR_CUSTOM_NULLIFY;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_E_ABORT);
    g_pol_state.enable_nullify = 0;

    // 9. Nested cross-context calls isolate outer vs inner CCtxCall TLS stack.
    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    void *proxy2 = NULL;
    CHECK(pCoCreateObjectInContext(&srv2, ctx2, &G_IID_DCOM207, &proxy2) == G_S_OK && proxy2 != NULL);
    void *popped = NULL;
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped == ctx1);
    call_release(popped);

    reset_events();
    g_stub_ctrl.mode = STUB_NESTED;
    g_stub_ctrl.hr1 = HR_CUSTOM_OUTER;
    g_stub_ctrl.hr2 = HR_CUSTOM_INNER;
    g_stub_ctrl.inner_proxy = proxy2;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1 && g_pol_state.event_count == 8);
    CHECK(g_pol_state.events[0].kind == G_CALLTYPE_SYNCCALL && g_pol_state.events[0].server_hr == G_S_OK);
    CHECK(g_pol_state.events[1].kind == G_CALLTYPE_SYNCENTER && g_pol_state.events[1].server_hr == G_S_OK);
    CHECK(g_pol_state.events[2].kind == G_CALLTYPE_SYNCCALL && g_pol_state.events[2].server_hr == G_S_OK);
    CHECK(g_pol_state.events[3].kind == G_CALLTYPE_SYNCENTER && g_pol_state.events[3].server_hr == G_S_OK);
    CHECK(g_pol_state.events[4].kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.events[4].server_hr == HR_CUSTOM_INNER);
    CHECK(g_pol_state.events[5].kind == G_CALLTYPE_SYNCRETURN && g_pol_state.events[5].server_hr == HR_CUSTOM_INNER);
    CHECK(g_pol_state.events[6].kind == G_CALLTYPE_SYNCLEAVE && g_pol_state.events[6].server_hr == HR_CUSTOM_OUTER);
    CHECK(g_pol_state.events[7].kind == G_CALLTYPE_SYNCRETURN && g_pol_state.events[7].server_hr == HR_CUSTOM_OUTER);
    call_release(proxy2);

    // 10. Forged reserved1 handle rejected by IRpcChannelBuffer::GetBuffer and SendReceive.
    {
        void **chv = *(void ***)gp1->channel;
        GRpcOleMessage forged_msg;
        memset(&forged_msg, 0, sizeof(forged_msg));
        forged_msg.reserved1 = (void *)(ULONG_PTR)0x00007C43FFFFFFF8ULL;
        forged_msg.cbBuffer = 16;
        forged_msg.iMethod = 3;
        DWORD status = 0;
        CHECK(((fn_GetBuffer)chv[3])(gp1->channel, &forged_msg, &G_IID_DCOM207) == G_E_INVALIDARG);
        CHECK(((fn_SendReceive)chv[4])(gp1->channel, &forged_msg, &status) == G_E_INVALIDARG);
    }

    // 11. Mid-callback PAGE_READONLY flip on RPCOLEMESSAGE page returns E_POINTER safely.
    void *msg_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(msg_page != NULL);
    gp1->custom_msg_page = msg_page;
    g_stub_ctrl.mode = STUB_PROTECT_MSG_RO;
    g_stub_ctrl.hr1 = HR_CUSTOM_TLS;
    g_stub_ctrl.protect_page = msg_page;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_E_POINTER);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(msg_page, 4096, PAGE_READWRITE, &old_prot) != 0);
    CHECK(((fn_FreeBuffer)(*(void ***)gp1->channel)[5])(gp1->channel, (GRpcOleMessage *)msg_page) == G_S_OK);
    gp1->custom_msg_page = NULL;
    CHECK(VirtualFree(msg_page, 0, MEM_RELEASE) != 0);

    // 12. CoUninitialize() inside Stub::Invoke drains TLS server call and retires CCtxCall.
    gp1->expect_uninit = 1;
    g_stub_ctrl.mode = STUB_UNINIT;
    g_stub_ctrl.hr1 = HR_CUSTOM_TLS;
    CHECK(((fn_InvokeProxy)(*(void ***)proxy1)[3])(proxy1) == G_S_OK);
    CHECK(g_stub_ctrl.invoke_checks_ok == 1);
    CHECK(g_stub_ctrl.uninit_tls_after == G_CO_E_NOTINITIALIZED);
    CHECK(g_stub_ctrl.uninit_direct_after == G_E_INVALIDARG);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(pDcomChannelSetHResult(NULL, NULL, G_E_FAIL) == G_RPC_E_CALL_COMPLETE);

    call_release(proxy1);
    CHECK(pCoRevokeClassObject(reg_cookie) == G_S_OK);
    call_release(ctx2);
    call_release(ctx1);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);
    CHECK(policy.refs == 1 && psf.refs == 1 && srv1.refs == 1 && srv2.refs == 1);
    pCoUninitialize();

    CHECK(FreeLibrary(combase) == TRUE);
    puts("PASS zero_dcom207");
    return 0;
}
