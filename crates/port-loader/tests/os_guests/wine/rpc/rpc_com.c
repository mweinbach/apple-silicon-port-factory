// Local MIDL proxy and stub using only guest callbacks. No COM activation or RPC transport.
// Lifetime checks adapted from Wine 12.0-rc2 dlls/rpcrt4/tests/cstub.c,
// Copyright 2006 Huw Davies, LGPL-2.1-or-later.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oaidl.h>
#include <oleauto.h>
#include <rpcproxy.h>
#include <stddef.h>

_Static_assert(sizeof(CInterfaceProxyHeader) == 8 && offsetof(ProxyFileInfo, TableSize) == 40, "proxy ABI");
_Static_assert(sizeof(MIDL_STUB_MESSAGE) == 400 && offsetof(MIDL_STUB_DESC, Version) == 76,
               "interpreter ABI");
_Static_assert(sizeof(CInterfaceStubHeader) == 32 && offsetof(CStdStubBuffer, pvServerObject) == 16,
               "stub ABI");
_Static_assert(offsetof(CStdStubBuffer, pPSFactory) == 40 && sizeof(RPCOLEMESSAGE) == 80, "COM ABI");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pRpcChannelBuffer) == 224, "channel ABI");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, dwStubPhase) == 272, "phase ABI");

#define RPC_METHODS(X)                                                                                \
    X(NdrDllGetClassObject)                                                                           \
    X(NdrDllCanUnloadNow) X(NdrCStdStubBuffer_Release) X(NdrCStdStubBuffer2_Release)                  \
        X(CStdStubBuffer_Connect) X(CStdStubBuffer_Disconnect) X(CStdStubBuffer_Invoke)               \
            X(CStdStubBuffer_DebugServerQueryInterface) X(CStdStubBuffer_DebugServerRelease)          \
                X(IUnknown_AddRef_Proxy) X(IUnknown_Release_Proxy) X(IUnknown_QueryInterface_Proxy)   \
                    X(NdrStubForwardingFunction) X(NdrStubInitialize) X(NdrStubGetBuffer)             \
                        X(NdrProxyInitialize) X(NdrProxyGetBuffer) X(NdrProxySendReceive)             \
                            X(NdrProxyFreeBuffer) X(NdrSimpleTypeMarshall) X(NdrSimpleTypeUnmarshall) \
                                X(NdrInterfacePointerBufferSize) X(NdrInterfacePointerMarshall)       \
                                    X(NdrInterfacePointerUnmarshall) X(NdrInterfacePointerFree)       \
                                        X(NdrInterfacePointerMemorySize)
#define INTERPRETER_METHODS(X) X(NdrStubCall) X(NdrStubCall2) X(NdrClientCall2)
#define DECLARE(name) static __typeof__(&name) fn_##name;
RPC_METHODS(DECLARE)
INTERPRETER_METHODS(DECLARE)
static LONG_PTR(WINAPI *fn_NdrpClientCall2)(PMIDL_STUB_DESC, PFORMAT_STRING, const ULONG_PTR *, BOOLEAN);

static const IID unknown_id = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID factory_id = {0xd5f569d0, 0x593b, 0x101a, {0xb5, 0x69, 8, 0, 0x2b, 0x2d, 0xbf, 0x7a}};
static const IID test_id = {0x371ba623, 0x50c2, 0x459b, {0xa0, 0x71, 0x74, 0x30, 0x11, 0x93, 0x07, 0x77}};
static CStdPSFactoryBuffer factory;
static MIDL_STUB_DESC descriptor;
static IRpcStubBuffer *stub;
static IRpcProxyBuffer *proxy;
static ULONG server_refs = 1, channel_refs = 1, buffer_calls, sends, frees, contexts, forwards, releases;
static ULONG request[3], reply;
static int failure;
#define OBSERVE(expr)            \
    do {                         \
        if (!(expr) && !failure) \
            failure = __LINE__;  \
    } while (0)

static int WINAPI lookup_id(REFIID iid, int *index) {
    if (memcmp(iid, &test_id, sizeof(*iid)))
        return 0;
    *index = 0;
    return 1;
}
static ULONG WINAPI release_stub(IRpcStubBuffer *object) {
    return fn_NdrCStdStubBuffer_Release(object, (IPSFactoryBuffer *)&factory);
}
static ULONG WINAPI add_server(IUnknown *self) {
    (void)self;
    return ++server_refs;
}
static ULONG WINAPI release_server(IUnknown *self) {
    (void)self;
    return --server_refs;
}
static ULONG_PTR *substitute_iid;
static HRESULT WINAPI query_server(IUnknown *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &test_id, sizeof(*iid)) && memcmp(iid, &unknown_id, sizeof(*iid)))
        return E_NOINTERFACE;
    if (substitute_iid) {
        *substitute_iid = (ULONG_PTR)&unknown_id;
        substitute_iid = NULL;
    }
    *out = self;
    add_server(self);
    return S_OK;
}
static IUnknownVtbl server_vtable = {query_server, add_server, release_server};
static IUnknown server = {&server_vtable};

static ULONG WINAPI add_channel(IRpcChannelBuffer *self) {
    (void)self;
    return ++channel_refs;
}
static ULONG WINAPI release_channel(IRpcChannelBuffer *self) {
    (void)self;
    return --channel_refs;
}
static HRESULT WINAPI channel_buffer(IRpcChannelBuffer *self, RPCOLEMESSAGE *message, REFIID iid) {
    (void)self;
    OBSERVE(!memcmp(iid, &test_id, sizeof(*iid)));
    OBSERVE(message->cbBuffer == (buffer_calls ? sizeof(reply) : sizeof(request)));
    message->Buffer = buffer_calls++ ? (void *)&reply : (void *)request;
    return S_OK;
}
static HRESULT WINAPI send_message(IRpcChannelBuffer *self, RPCOLEMESSAGE *message, ULONG *status) {
    ++sends;
    OBSERVE(message->iMethod == (3 | 0x8000) && message->cbBuffer == 4);
    OBSERVE(message->Buffer == request && request[0] == 23);
    message->iMethod &= ~0x8000;
    *status = 0;
    return IRpcStubBuffer_Invoke(stub, message, self);
}
static HRESULT WINAPI free_message(IRpcChannelBuffer *self, RPCOLEMESSAGE *message) {
    (void)self;
    OBSERVE(message->Buffer == &reply && message->cbBuffer == sizeof(reply));
    ++frees;
    return S_OK;
}
static HRESULT WINAPI context(IRpcChannelBuffer *self, DWORD *kind, void **value) {
    ++contexts;
    *kind = MSHCTX_INPROC;
    *value = self;
    return S_OK;
}
static IRpcChannelBufferVtbl channel_vtable = {NULL,         add_channel,  release_channel, channel_buffer,
                                               send_message, free_message, context,         NULL};
static IRpcChannelBuffer channel = {&channel_vtable};

static void __RPC_STUB dispatch(IRpcStubBuffer *object, IRpcChannelBuffer *transport, RPC_MESSAGE *msg,
                                DWORD *phase) {
    MIDL_STUB_MESSAGE local = {0};
    OBSERVE(*phase == STUB_UNMARSHAL && object == stub && transport == &channel);
    OBSERVE(((CStdStubBuffer *)object)->pvServerObject == &server && channel_refs == 2);
    fn_NdrStubInitialize(msg, &local, &descriptor, transport);
    OBSERVE(!local.IsClient && local.pRpcChannelBuffer == &channel);
    OBSERVE(local.dwDestContext == MSHCTX_INPROC && local.pvDestContext == &channel);
    OBSERVE(local.Buffer == (BYTE *)request && local.BufferEnd == (BYTE *)request + 4);
    ULONG value = 0;
    fn_NdrSimpleTypeUnmarshall(&local, (BYTE *)&value, USER_MARSHAL_FC_ULONG);
    *phase = STUB_CALL_SERVER;
    value = 2 * value + 1;
    *phase = STUB_MARSHAL;
    local.BufferLength = sizeof(value);
    fn_NdrStubGetBuffer(object, transport, &local);
    OBSERVE(local.Buffer == (BYTE *)&reply && msg->Buffer == &reply);
    OBSERVE(local.BufferStart == (BYTE *)request && local.BufferEnd == (BYTE *)request + 4);
    fn_NdrSimpleTypeMarshall(&local, (BYTE *)&value, USER_MARSHAL_FC_ULONG);
}
typedef int(WINAPI *TestMethod)(IUnknown *, ULONG, ULONG *);
static int WINAPI proxy_call(IUnknown *iface, ULONG value, ULONG *result) {
    RPC_MESSAGE msg = {0};
    MIDL_STUB_MESSAGE client = {0};
    fn_NdrProxyInitialize(iface, &msg, &client, &descriptor, 3);
    CHECK(client.IsClient && client.pRpcChannelBuffer == &channel && channel_refs == 2);
    CHECK(client.dwDestContext == MSHCTX_INPROC && client.pvDestContext == &channel);
    client.BufferLength = sizeof(request);
    fn_NdrProxyGetBuffer(iface, &client);
    CHECK(client.Buffer == (BYTE *)request && client.BufferEnd == (BYTE *)request + sizeof(request));
    CHECK(client.fBufferValid && client.dwStubPhase == PROXY_MARSHAL);
    fn_NdrSimpleTypeMarshall(&client, (BYTE *)&value, USER_MARSHAL_FC_ULONG);
    CHECK(client.Buffer == (BYTE *)request + 4);
    fn_NdrProxySendReceive(iface, &client);
    CHECK(client.dwStubPhase == PROXY_UNMARSHAL && client.BufferLength == sizeof(reply));
    CHECK(client.BufferStart == (BYTE *)&reply && client.BufferEnd == (BYTE *)&reply + 4);
    fn_NdrSimpleTypeUnmarshall(&client, (BYTE *)result, USER_MARSHAL_FC_ULONG);
    // Client cleanup must retain the channel independently of the released proxy.
    IRpcProxyBuffer_Disconnect(proxy);
    CHECK(IRpcProxyBuffer_Release(proxy) == 1 && IUnknown_Release(iface) == 0);
    CHECK(channel_refs == 1);
    fn_NdrProxyFreeBuffer(iface, &client);
    CHECK(!client.pRpcChannelBuffer && !client.fBufferValid && !channel_refs);
    return 0;
}
static HRESULT WINAPI base_invoke(IRpcStubBuffer *self, RPCOLEMESSAGE *msg, IRpcChannelBuffer *chan) {
    (void)self;
    OBSERVE(chan == &channel && msg->iMethod == 7);
    msg->iMethod = 9;
    ++forwards;
    return S_OK;
}
static ULONG WINAPI release_base(IRpcStubBuffer *self) {
    (void)self;
    ++releases;
    return 0;
}

// Integral Oi2 method, including all four Win64 stack arguments after the
// register window. Descriptor layout follows Wine 12.0-rc2 tools/widl/typegen.c,
// Copyright 2005-2006 Eric Kohl and Robert Shearman, LGPL-2.1-or-later.
static unsigned char format[] = {
    0x33, 0x6c, 0,  0, 0, 0,    3,    0,    72, 0,    32, 0,    20,   0,    0x44, 8,  10, 1, 0,
    0,    0,    0,  0, 0, 0,    0,    0x48, 0,  8,    0,  1,    0,    0x48, 0,    16, 0,  9, 0,
    0x58, 1,    24, 0, 6, 0,    0x50, 0x21, 32, 0,    11, 0,    0x48, 0,    40,   0,  11, 0, 0x48,
    1,    48,   0,  9, 0, 0x48, 0,    56,   0,  0xb8, 0,  0x70, 0,    64,   0,    8,  0,
};
static DWORD *active_phase;
static MIDL_STUB_DESC integer_desc = {.Version = 0x50002};
static ULONGLONG wire_request[4];
static IRpcStubBuffer *integral_stub;
static ULONG wire_refs = 1, wire_frees;
static ULONGLONG wire[3];
static ULONG calls;
#define HYPER_VALUE 0x123456789abcdef0ULL
static HRESULT WINAPI compute(IUnknown *self, BYTE a, ULONG b, SHORT *c, LONGLONG *d, LONGLONG e, ULONG *f,
                              INT_PTR g) {
    (void)self;
    OBSERVE(!active_phase || *active_phase == STUB_CALL_SERVER);
    OBSERVE(server_refs == (integral_stub ? 3u : 2u) && a == 0x7f && b == 0xfedcba98 && *c == 0x1234);
    OBSERVE(!*d && e == HYPER_VALUE && *f == 0x9876 && g == -3);
    *c = 0x4567;
    *d = e + 1;
    ++calls;
    return E_FAIL;
}
// enum16 uses a 32-bit native referent. Floating parameters stay behind
// pointers so their payloads survive the round trip without FP promotion.
static HRESULT WINAPI compute_references(IUnknown *self, BYTE a, ULONG b, LONG *c, DOUBLE *d, LONGLONG e,
                                         FLOAT *f, INT_PTR g) {
    ULONG f_bits;
    ULONGLONG d_bits;
    (void)self;
    memcpy(&f_bits, f, sizeof(f_bits));
    memcpy(&d_bits, d, sizeof(d_bits));
    OBSERVE(server_refs == 3 && a == 0x7f && b == 0xfedcba98 && *c == 0x1234);
    OBSERVE(!d_bits && e == HYPER_VALUE && f_bits == 0x9876 && g == -3);
    *c = 0x4567;
    d_bits = e + 1;
    memcpy(d, &d_bits, sizeof(d_bits));
    ++calls;
    return E_FAIL;
}
static HRESULT WINAPI get_reply(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, REFIID iid) {
    (void)self;
    if (msg->iMethod == 0x8003) {
        OBSERVE(wire_refs == 3 && msg->cbBuffer == sizeof(wire_request));
        memset(wire_request, 0xaa, sizeof(wire_request));
        msg->Buffer = wire_request;
        return S_OK;
    }
    OBSERVE(!active_phase || *active_phase == STUB_MARSHAL);
    OBSERVE(!memcmp(iid, &test_id, sizeof(*iid)) && msg->cbBuffer == 20);
    msg->Buffer = wire;
    msg->cbBuffer = sizeof(wire);
    return S_OK;
}
static LONG_PTR WINAPI integral_proxy(IUnknown *self, BYTE a, ULONG b, SHORT *c, LONGLONG *d, LONGLONG e,
                                      ULONG *f, INT_PTR g) {
    return fn_NdrClientCall2(&integer_desc, format, self, a, b, c, d, e, f, g).Simple;
}
static ULONG WINAPI drop_integral(IRpcStubBuffer *self) {
    return fn_NdrCStdStubBuffer_Release(self, ((CStdStubBuffer *)self)->pPSFactory);
}
static ULONG WINAPI add_wire(IRpcChannelBuffer *self) {
    (void)self;
    return ++wire_refs;
}
static ULONG WINAPI release_wire(IRpcChannelBuffer *self) {
    (void)self;
    return --wire_refs;
}
static HRESULT WINAPI free_wire(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg) {
    (void)self;
    OBSERVE(wire_refs == 3 && msg->Buffer == wire && msg->cbBuffer == 20);
    ++wire_frees;
    return S_OK;
}
static void reverse(BYTE *start, size_t count) {
    for (size_t i = 0; i < count / 2; ++i) {
        BYTE saved = start[i];
        start[i] = start[count - 1 - i];
        start[count - 1 - i] = saved;
    }
}
static HRESULT WINAPI send_wire(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, ULONG *status) {
    OBSERVE(wire_refs == 3 && msg->iMethod == 0x8003 && msg->Buffer == wire_request);
    OBSERVE(msg->cbBuffer == 32 && wire_request[0] == 0xfedcba980000007fULL);
    OBSERVE(wire_request[1] == 0x1234 && wire_request[2] == HYPER_VALUE);
    OBSERVE(wire_request[3] == 0xfffffffd00009876ULL);
    *status = 0;
    msg->iMethod = 3;
    HRESULT hr = IRpcStubBuffer_Invoke(integral_stub, msg, self);
    OBSERVE(hr == S_OK && msg->Buffer == wire && msg->cbBuffer == 20);
    if (wire_frees & 1) {
        BYTE *bytes = (BYTE *)wire;
        reverse(bytes, 2);
        reverse(bytes + 8, 8);
        reverse(bytes + 16, 4);
        msg->dataRepresentation = 0;
    }
    return hr;
}
static HRESULT WINAPI proxy_unknown_query(IUnknown *self, REFIID iid, void **out) {
    return fn_IUnknown_QueryInterface_Proxy(self, iid, out);
}
static ULONG WINAPI proxy_unknown_add(IUnknown *self) {
    return fn_IUnknown_AddRef_Proxy(self);
}
static ULONG WINAPI proxy_unknown_drop(IUnknown *self) {
    return fn_IUnknown_Release_Proxy(self);
}
static BYTE proxy_format[sizeof(format)];
static unsigned short proxy_offsets[4];
static const MIDL_STUBLESS_PROXY_INFO proxy_info = {
    .pStubDesc = &integer_desc, .ProcFormatString = proxy_format, .FormatStringOffset = proxy_offsets};
struct Version2Proxy {
    const MIDL_STUBLESS_PROXY_INFO *info;
    const IID *iid;
    void *slots[4];
};
static const struct Version2Proxy generated_v2 = {
    &proxy_info, &test_id, {proxy_unknown_query, proxy_unknown_add, proxy_unknown_drop, (void *)-1}};
_Static_assert(offsetof(struct Version2Proxy, slots) == 16, "version-2 vtable header");
_Static_assert(sizeof(MIDL_STUBLESS_PROXY_INFO) == 48, "version-2 metadata");

static int exercise_client(IUnknown *server_object, CInterfaceStubVtbl *table, IRpcChannelBuffer *transport,
                           unsigned short version, BOOL numeric) {
    ULONG initial_calls = calls, initial_frees = wire_frees;
    CStdPSFactoryBuffer local_factory = {0};
    CINTERFACE_PROXY_VTABLE(4)
    generated = {{&test_id},
                 {fn_IUnknown_QueryInterface_Proxy, fn_IUnknown_AddRef_Proxy, fn_IUnknown_Release_Proxy,
                  integral_proxy}};
    PCInterfaceProxyVtblList proxies[] = {
        version == 2 ? (PCInterfaceProxyVtblList)&generated_v2 : (PCInterfaceProxyVtblList)&generated, NULL};
    memcpy(proxy_format, format, sizeof(format));
    PCInterfaceStubVtblList stubs[] = {table, NULL};
    PCInterfaceName names[] = {"IIntegral", NULL};
    ProxyFileInfo info = {proxies, stubs, names, NULL, lookup_id, 1, version, NULL, 0, 0, 0};
    const ProxyFileInfo *files[] = {&info, NULL};
    IPSFactoryBuffer *psf = NULL;
    IRpcProxyBuffer *buffer = NULL;
    IUnknown *iface = NULL;
    CHECK(fn_NdrDllGetClassObject(&test_id, &factory_id, (void **)&psf, files, NULL, &local_factory) == S_OK);
    CHECK(IPSFactoryBuffer_CreateStub(psf, &test_id, server_object, &integral_stub) == S_OK &&
          server_refs == 2);
    CHECK(IPSFactoryBuffer_CreateProxy(psf, NULL, &test_id, &buffer, (void **)&iface) == S_OK);
    CHECK(IRpcProxyBuffer_Connect(buffer, transport) == S_OK && wire_refs == 2);
    __typeof__(&integral_proxy) method = (void *)((void **)iface->lpVtbl)[3];
    CHECK((HRESULT)method(iface, 0, 0, NULL, NULL, 0, NULL, 0) == HRESULT_FROM_WIN32(RPC_X_NULL_REF_POINTER));
    if (version == 2) {
        CHECK((void *)iface->lpVtbl != (void *)generated_v2.slots);
        CHECK(((void *const *)iface->lpVtbl)[-2] == &proxy_info);
        CHECK(((void *const *)iface->lpVtbl)[-1] == &test_id);
        CHECK(generated_v2.slots[3] == (void *)-1 && (void *)method != (void *)-1);
        proxy_format[6] = 4;
        CHECK((HRESULT)method(iface, 0, 0, NULL, NULL, 0, NULL, 0) ==
              HRESULT_FROM_WIN32(RPC_X_BAD_STUB_DATA));
        proxy_format[6] = 3;
    }
    CHECK(calls == initial_calls && wire_frees == initial_frees);
    if (numeric) {
        __typeof__(&compute_references) refs = (void *)((void **)iface->lpVtbl)[3];
        LONG c = 0x8000;
        ULONG f_bits = 0x9876;
        ULONGLONG d_bits = ~0ULL;
        FLOAT f;
        DOUBLE d;
        memcpy(&d, &d_bits, sizeof(d));
        memcpy(&f, &f_bits, sizeof(f));
        CHECK(refs(iface, 0x7f, 0xfedcba98, &c, &d, HYPER_VALUE, &f, -3) ==
              HRESULT_FROM_WIN32(RPC_X_ENUM_VALUE_OUT_OF_RANGE));
        memcpy(&d_bits, &d, sizeof(d_bits));
        CHECK(c == 0x8000 && !d_bits && calls == initial_calls && wire_frees == initial_frees);
        for (unsigned i = 0; i < 2; ++i) {
            c = 0x1234;
            CHECK(refs(iface, 0x7f, 0xfedcba98, &c, &d, HYPER_VALUE, &f, -3) == E_FAIL);
            memcpy(&d_bits, &d, sizeof(d_bits));
            memcpy(&f_bits, &f, sizeof(f_bits));
            CHECK(c == 0x4567 && d_bits == HYPER_VALUE + 1 && f_bits == 0x9876);
            CHECK(calls == initial_calls + i + 1 && wire_frees == initial_frees + i + 1);
            CHECK(wire_refs == 2 && server_refs == 2);
        }
    }
    for (unsigned i = 0; !numeric && i < 2; ++i) {
        SHORT c = 0x1234;
        LONGLONG d = -1;
        ULONG f = 0x9876;
        HRESULT hr;
        if (!i || version == 2) {
            hr = (HRESULT)method(iface, 0x7f, 0xfedcba98, &c, &d, HYPER_VALUE, &f, -3);
        } else {
            ULONG_PTR args[] = {(ULONG_PTR)iface, 0x7f,        0xfedcba98,    (ULONG_PTR)&c,
                                (ULONG_PTR)&d,    HYPER_VALUE, (ULONG_PTR)&f, (ULONG_PTR)-3};
            hr = (HRESULT)fn_NdrpClientCall2(&integer_desc, format, args, TRUE);
        }
        CHECK(hr == E_FAIL && c == 0x4567 && d == HYPER_VALUE + 1 && f == 0x9876);
        CHECK(calls == initial_calls + i + 1 && wire_frees == initial_frees + i + 1);
        CHECK(wire_refs == 2 && server_refs == 2);
    }
    CHECK(IUnknown_Release(iface) == 1 && IRpcProxyBuffer_Release(buffer) == 0 && wire_refs == 1);
    IRpcStubBuffer_Disconnect(integral_stub);
    CHECK(IRpcStubBuffer_Release(integral_stub) == 0 && server_refs == 1);
    integral_stub = NULL;
    CHECK(IPSFactoryBuffer_Release(psf) == 0 && fn_NdrDllCanUnloadNow(&local_factory) == S_OK);
    return 0;
}

static int exercise_interpreter(void) {
    struct Methods {
        IUnknownVtbl unknown;
        __typeof__(&compute) method;
    };
    _Static_assert(offsetof(struct Methods, method) == 24, "vtable slot");
    struct Methods vtable = {{query_server, add_server, release_server}, compute};
    IUnknown object = {&vtable.unknown};
    IRpcChannelBufferVtbl transport = {.AddRef = add_wire,
                                       .Release = release_wire,
                                       .GetBuffer = get_reply,
                                       .GetDestCtx = context,
                                       .SendReceive = send_wire,
                                       .FreeBuffer = free_wire};
    IRpcChannelBuffer loopback = {&transport};
    MIDL_STUB_DESC desc = {.Version = 0x50002};
    unsigned short offsets[4] = {0};
    MIDL_SERVER_INFO info = {.pStubDesc = &desc, .ProcString = format, .FmtStringOffset = offsets};
    CInterfaceStubVtbl table = {{&test_id, &info, 4, NULL}, {.Release = drop_integral}};
    CStdStubBuffer local = {.lpVtbl = &table.Vtbl, .RefCount = 1, .pvServerObject = &object};
    IRpcStubBuffer *iface = (IRpcStubBuffer *)&local;
    for (int mode = 0; mode < 3; ++mode) {
        ULONGLONG input[4] = {0xfedcba9800007f00ULL, 0x1234, HYPER_VALUE, 0xfffffffd00009876ULL};
        RPC_MESSAGE message = {.DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION,
                               .ProcNum = 3,
                               .Buffer = (BYTE *)input + 1,
                               .BufferLength = sizeof(input) - 1};
        DWORD phase = 0x5555;
        active_phase = mode < 2 ? &phase : NULL;
        memset(wire, 0xaa, sizeof(wire));
        if (mode == 0)
            CHECK(fn_NdrStubCall2(iface, &loopback, &message, &phase) == S_OK);
        if (mode == 1)
            CHECK(fn_NdrStubCall(iface, &loopback, &message, &phase) == S_OK);
        if (mode == 2)
            CHECK(fn_CStdStubBuffer_Invoke(iface, (RPCOLEMESSAGE *)&message, &loopback) == S_OK);
        CHECK(!active_phase || *active_phase == STUB_MARSHAL);
        CHECK(message.Buffer == wire && message.BufferLength == 20);
        CHECK(wire[0] == 0x4567 && wire[1] == HYPER_VALUE + 1 && wire[2] == 0xaaaaaaaa80004005ULL);
        CHECK(server_refs == 1 && calls == (ULONG)mode + 1);
    }
    CHECK(!exercise_client(&object, &table, &loopback, 1, FALSE));
    CHECK(!exercise_client(&object, &table, &loopback, 2, FALSE));
    struct ReferenceMethods {
        IUnknownVtbl unknown;
        __typeof__(&compute_references) method;
    };
    struct ReferenceMethods numeric = {{query_server, add_server, release_server}, compute_references};
    object.lpVtbl = &numeric.unknown;
    format[42] = 0x0d; // enum16 *
    format[48] = 0x0c; // double *
    format[60] = 0x0a; // float *
    return exercise_client(&object, &table, &loopback, 2, TRUE);
}

// MIDL -Oicf records. The GUID tail resolves a backward reference to
// FC_SMFARRAY; each pointer is a simple reference, never a wire pointer.
static BYTE record_types[] = {
    0x1d, 0,    8,    0,    1,    0x5b, 0x15, 3, 16, 0, 8, 6, 6,    0x4c,
    0,    0xf1, 0xff, 0x5b, 0x15, 3,    16,   0, 8,  8, 8, 8, 0x5c, 0x5b,
};
static BYTE record_proc[] = {
    0x33, 0x64, 3,  0, 40, 0, 32,   0,    36, 0, 4, 4, 0x0a, 1, 8,  0, 6, 0,
    0x1a, 1,    16, 0, 18, 0, 0x12, 0x41, 24, 0, 6, 0, 0x70, 0, 32, 0, 8, 0,
};
static const RECT before = {-33, -44, 550, 660}, after = {-2, 10, 3000, 4567};
static const GUID empty_id;
static ULONGLONG record_reply[5];
static unsigned record_mode;
static HRESULT WINAPI compute_record(IUnknown *self, const GUID *arg, RECT *rect, GUID *out) {
    (void)self;
    OBSERVE(server_refs == 3 && !memcmp(arg, &test_id, sizeof(*arg)));
    OBSERVE(!memcmp(rect, &before, sizeof(*rect)) && !memcmp(out, &empty_id, sizeof(*out)));
    *rect = after;
    *out = factory_id;
    ++calls;
    return S_FALSE;
}
static HRESULT WINAPI get_record(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, REFIID iid) {
    (void)self;
    OBSERVE(wire_refs == 3 && !memcmp(iid, &test_id, sizeof(*iid)));
    if (msg->iMethod == 0x8003) {
        OBSERVE(msg->cbBuffer == 32);
        msg->Buffer = wire_request;
    } else {
        OBSERVE(msg->iMethod == 3 && msg->cbBuffer == 36);
        msg->Buffer = record_reply;
    }
    return S_OK;
}
static void reverse_record(RPCOLEMESSAGE *msg, BOOL returning) {
    BYTE *bytes = msg->Buffer;
    BYTE *guid = bytes + (returning ? 16 : 0), *rect = bytes + (returning ? 0 : 16);
    reverse(guid, 4);
    reverse(guid + 4, 2);
    reverse(guid + 6, 2);
    for (unsigned i = 0; i < 4; ++i)
        reverse(rect + 4 * i, 4);
    if (returning)
        reverse(bytes + 32, 4);
    msg->dataRepresentation = 0;
}
static HRESULT WINAPI send_record(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, ULONG *status) {
    OBSERVE(wire_refs == 3 && msg->Buffer == wire_request && msg->cbBuffer == 32);
    OBSERVE(!memcmp(wire_request, &test_id, sizeof(test_id)) &&
            !memcmp(wire_request + 2, &before, sizeof(before)));
    msg->iMethod = 3;
    *status = 0;
    if (record_mode == 1)
        reverse_record(msg, FALSE);
    HRESULT hr = IRpcStubBuffer_Invoke(integral_stub, msg, self);
    OBSERVE(hr == S_OK && msg->Buffer == record_reply && msg->cbBuffer == 36);
    if (record_mode == 1)
        reverse_record(msg, TRUE);
    if (record_mode == 2)
        msg->cbBuffer = 35;
    return hr;
}
static HRESULT WINAPI free_record(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg) {
    (void)self;
    OBSERVE(wire_refs == 3 && msg->Buffer == record_reply);
    ++wire_frees;
    return S_OK;
}
static int exercise_records(void) {
    _Static_assert(sizeof(RECT) == 16 && sizeof(GUID) == 16, "record ABI");
    struct RecordMethods {
        IUnknownVtbl unknown;
        __typeof__(&compute_record) method;
    };
    struct RecordMethods methods = {{query_server, add_server, release_server}, compute_record};
    IUnknown object = {&methods.unknown};
    IRpcChannelBufferVtbl transport = {.AddRef = add_wire,
                                       .Release = release_wire,
                                       .GetBuffer = get_record,
                                       .GetDestCtx = context,
                                       .SendReceive = send_record,
                                       .FreeBuffer = free_record};
    IRpcChannelBuffer loopback = {&transport};
    memcpy(proxy_format, record_proc, sizeof(record_proc));
    integer_desc.pFormatTypes = record_types;
    MIDL_SERVER_INFO info = {
        .pStubDesc = &integer_desc, .ProcString = record_proc, .FmtStringOffset = proxy_offsets};
    CInterfaceStubVtbl table = {{&test_id, &info, 4, NULL}, {.Release = drop_integral}};
    PCInterfaceProxyVtblList proxies[] = {(PCInterfaceProxyVtblList)&generated_v2, NULL};
    PCInterfaceStubVtblList stubs[] = {&table, NULL};
    PCInterfaceName names[] = {"IRecord", NULL};
    ProxyFileInfo file = {proxies, stubs, names, NULL, lookup_id, 1, 2, NULL, 0, 0, 0};
    const ProxyFileInfo *files[] = {&file, NULL};
    CStdPSFactoryBuffer local = {0};
    IPSFactoryBuffer *psf = NULL;
    IRpcProxyBuffer *buffer = NULL;
    IUnknown *iface = NULL;
    CHECK(fn_NdrDllGetClassObject(&test_id, &factory_id, (void **)&psf, files, NULL, &local) == S_OK);
    CHECK(IPSFactoryBuffer_CreateStub(psf, &test_id, &object, &integral_stub) == S_OK && server_refs == 2);
    CHECK(IPSFactoryBuffer_CreateProxy(psf, NULL, &test_id, &buffer, (void **)&iface) == S_OK);
    CHECK(IRpcProxyBuffer_Connect(buffer, &loopback) == S_OK && wire_refs == 2);
    __typeof__(&compute_record) method = (void *)((void **)iface->lpVtbl)[3];
    ULONG initial_calls = calls, initial_frees = wire_frees;
    RECT rect = before;
    GUID out = unknown_id;
    HRESULT bad = HRESULT_FROM_WIN32(RPC_X_BAD_STUB_DATA);
    record_types[22] = 9;
    CHECK(method(iface, &test_id, &rect, &out) == bad);
    record_types[22] = 8;
    GUID *short_input = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(GUID) - 1);
    CHECK(short_input && method(iface, short_input, &rect, &out) == bad);
    CHECK(HeapFree(GetProcessHeap(), 0, short_input));
    CHECK(calls == initial_calls && wire_frees == initial_frees && !memcmp(&out, &unknown_id, sizeof(out)));
    for (record_mode = 0; record_mode < 3; ++record_mode) {
        rect = before;
        out = unknown_id;
        CHECK(method(iface, &test_id, &rect, &out) == (record_mode == 2 ? bad : S_FALSE));
        CHECK(!memcmp(&rect, record_mode == 2 ? &before : &after, sizeof(rect)));
        CHECK(!memcmp(&out, record_mode == 2 ? &empty_id : &factory_id, sizeof(out)));
        CHECK(wire_refs == 2 && server_refs == 2 && calls == initial_calls + record_mode + 1);
        CHECK(wire_frees == initial_frees + record_mode + 1);
    }
    CHECK(IUnknown_Release(iface) == 1 && IRpcProxyBuffer_Release(buffer) == 0 && wire_refs == 1);
    IRpcStubBuffer_Disconnect(integral_stub);
    CHECK(IRpcStubBuffer_Release(integral_stub) == 0 && server_refs == 1);
    integral_stub = NULL;
    CHECK(IPSFactoryBuffer_Release(psf) == 0 && fn_NdrDllCanUnloadNow(&local) == S_OK);
    integer_desc.pFormatTypes = NULL;
    return 0;
}

#define WIN64_FIELD(type, field, byte_offset) \
    _Static_assert(offsetof(type, field) == (byte_offset), #type "." #field)
#define WIN64_SLOT(type, method, index) WIN64_FIELD(type##Vtbl, method, 8 * (index))
_Static_assert(sizeof(TYPEATTR) == 96 && sizeof(FUNCDESC) == 88 && sizeof(TLIBATTR) == 32, "type info ABI");
_Static_assert(sizeof(ELEMDESC) == 32 && sizeof(TYPEDESC) == 16, "type element ABI");
_Static_assert(sizeof(MIDL_STUB_DESC) == 152 && sizeof(MIDL_SERVER_INFO) == 64, "generated metadata ABI");
WIN64_FIELD(TYPEATTR, typekind, 44);
WIN64_FIELD(TYPEATTR, cFuncs, 48);
WIN64_FIELD(TYPEATTR, cImplTypes, 52);
WIN64_FIELD(TYPEATTR, cbSizeVft, 54);
WIN64_FIELD(TYPEATTR, wTypeFlags, 58);
WIN64_FIELD(FUNCDESC, lprgelemdescParam, 16);
WIN64_FIELD(FUNCDESC, funckind, 24);
WIN64_FIELD(FUNCDESC, invkind, 28);
WIN64_FIELD(FUNCDESC, callconv, 32);
WIN64_FIELD(FUNCDESC, cParams, 36);
WIN64_FIELD(FUNCDESC, cParamsOpt, 38);
WIN64_FIELD(FUNCDESC, oVft, 40);
WIN64_FIELD(FUNCDESC, elemdescFunc, 48);
WIN64_FIELD(TYPEDESC, vt, 8);
WIN64_FIELD(ELEMDESC, paramdesc.wParamFlags, 24);
WIN64_FIELD(TLIBATTR, syskind, 20);
WIN64_SLOT(ITypeInfo, GetTypeAttr, 3);
WIN64_SLOT(ITypeInfo, GetFuncDesc, 5);
WIN64_SLOT(ITypeInfo, GetRefTypeOfImplType, 8);
WIN64_SLOT(ITypeInfo, GetRefTypeInfo, 14);
WIN64_SLOT(ITypeInfo, GetContainingTypeLib, 18);
WIN64_SLOT(ITypeInfo, ReleaseTypeAttr, 19);
WIN64_SLOT(ITypeInfo, ReleaseFuncDesc, 20);
WIN64_SLOT(ITypeLib, GetLibAttr, 7);
WIN64_SLOT(ITypeLib, ReleaseTLibAttr, 12);
_Static_assert(SYS_WIN64 == 3 && TKIND_INTERFACE == 3 && CC_STDCALL == 4, "type constants");
_Static_assert(VT_HRESULT == 25 && VT_PTR == 26 && PARAMFLAG_FRETVAL == 8, "argument constants");
_Static_assert(FUNC_VIRTUAL == 0 && FUNC_PUREVIRTUAL == 1 && INVOKE_FUNC == 1, "call constants");
#undef WIN64_SLOT
#undef WIN64_FIELD

// Win64 ITypeInfo descriptors are borrowed only for the duration of a
// getter/release pair. Destroy all source type data before the first call.
static HRESULT(WINAPI *fn_CreateProxyFromTypeInfo)(ITypeInfo *, IUnknown *, REFIID, IRpcProxyBuffer **,
                                                   void **);
static HRESULT(WINAPI *fn_CreateStubFromTypeInfo)(ITypeInfo *, REFIID, IUnknown *, IRpcStubBuffer **);
static ITypeInfo custom_info, parent_info;
static ITypeLib custom_library;
static TYPEATTR custom_attr, parent_attr;
static TLIBATTR library_attr;
static FUNCDESC custom_function;
static ULONG info_refs = 1, parent_refs = 1, library_refs = 1;
static ULONG attr_drops, parent_drops, library_drops, function_drops;
static ULONG WINAPI info_add(ITypeInfo *self) {
    return self == &custom_info ? ++info_refs : ++parent_refs;
}
static ULONG WINAPI info_release(ITypeInfo *self) {
    return self == &custom_info ? --info_refs : --parent_refs;
}
static HRESULT WINAPI get_attr(ITypeInfo *self, TYPEATTR **out) {
    OBSERVE((self == &custom_info && info_refs == 2) || (self == &parent_info && parent_refs == 2));
    *out = self == &custom_info ? &custom_attr : &parent_attr;
    return S_OK;
}
static void WINAPI release_attr(ITypeInfo *self, TYPEATTR *attr) {
    if (self == &custom_info) {
        OBSERVE(attr == &custom_attr);
        ++attr_drops;
    } else {
        OBSERVE(self == &parent_info && attr == &parent_attr);
        ++parent_drops;
    }
}
static HRESULT WINAPI get_function(ITypeInfo *self, UINT index, FUNCDESC **out) {
    OBSERVE(self == &custom_info && index == 0 && info_refs == 2);
    *out = &custom_function;
    return S_OK;
}
static void WINAPI release_function(ITypeInfo *self, FUNCDESC *desc) {
    OBSERVE(self == &custom_info && desc == &custom_function && info_refs == 2);
    ++function_drops;
}
static HRESULT WINAPI parent_handle(ITypeInfo *self, UINT index, HREFTYPE *out) {
    OBSERVE(index == 0 && self == &custom_info);
    *out = 0x8abc;
    return S_OK;
}
static HRESULT WINAPI get_parent(ITypeInfo *self, HREFTYPE handle, ITypeInfo **out) {
    OBSERVE(handle == 0x8abc && self == &custom_info);
    *out = &parent_info;
    info_add(&parent_info);
    return S_OK;
}
static ULONG WINAPI library_add(ITypeLib *self) {
    OBSERVE(self == &custom_library);
    return ++library_refs;
}
static ULONG WINAPI library_release(ITypeLib *self) {
    OBSERVE(self == &custom_library);
    return --library_refs;
}
static HRESULT WINAPI get_library(ITypeInfo *self, ITypeLib **out, UINT *index) {
    OBSERVE(self == &custom_info);
    if (index)
        *index = 9;
    *out = &custom_library;
    library_add(&custom_library);
    return S_OK;
}
static HRESULT WINAPI get_lib_attr(ITypeLib *self, TLIBATTR **out) {
    OBSERVE(self == &custom_library && library_refs == 2);
    *out = &library_attr;
    return S_OK;
}
static void WINAPI release_lib_attr(ITypeLib *self, TLIBATTR *attr) {
    OBSERVE(self == &custom_library && library_refs == 2 && attr == &library_attr);
    ++library_drops;
}
static HRESULT WINAPI compute_type(IUnknown *self, ULONG a, LONG *b, LONGLONG *c) {
    (void)self;
    OBSERVE(server_refs == 3 && a == 0x76543210 && *b == -77 && !*c);
    *b = -99;
    *c = HYPER_VALUE;
    ++calls;
    return S_FALSE;
}
static HRESULT WINAPI get_type_wire(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, REFIID iid) {
    (void)self;
    OBSERVE(wire_refs == 3 && !memcmp(iid, &test_id, sizeof(*iid)));
    if (msg->iMethod == 0x8003) {
        OBSERVE(msg->cbBuffer == 8);
        msg->Buffer = wire_request;
    } else {
        OBSERVE(msg->iMethod == 3 && msg->cbBuffer == 20);
        msg->Buffer = wire;
    }
    return S_OK;
}
static HRESULT WINAPI send_type_wire(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, ULONG *status) {
    OBSERVE(msg->Buffer == wire_request && msg->cbBuffer == 8 && wire_request[0] == 0xffffffb376543210ULL);
    msg->iMethod = 3;
    *status = 0;
    HRESULT hr = IRpcStubBuffer_Invoke(integral_stub, msg, self);
    OBSERVE(hr == S_OK && msg->Buffer == wire && msg->cbBuffer == 20);
    return hr;
}
static int exercise_typeinfo(void) {
    ITypeInfoVtbl type_vtbl = {
        .AddRef = info_add,
        .Release = info_release,
        .GetTypeAttr = get_attr,
        .ReleaseTypeAttr = release_attr,
        .GetFuncDesc = get_function,
        .ReleaseFuncDesc = release_function,
        .GetRefTypeOfImplType = parent_handle,
        .GetRefTypeInfo = get_parent,
        .GetContainingTypeLib = get_library,
    };
    ITypeLibVtbl library_vtbl = {
        .AddRef = library_add,
        .Release = library_release,
        .GetLibAttr = get_lib_attr,
        .ReleaseTLibAttr = release_lib_attr,
    };
    custom_info.lpVtbl = parent_info.lpVtbl = &type_vtbl;
    custom_library.lpVtbl = &library_vtbl;
    library_attr.syskind = SYS_WIN64;
    custom_attr = (TYPEATTR){
        .guid = test_id, .typekind = TKIND_INTERFACE, .cFuncs = 1, .cImplTypes = 1, .cbSizeVft = 32};
    parent_attr = (TYPEATTR){.guid = unknown_id, .typekind = TKIND_INTERFACE, .cFuncs = 3, .cbSizeVft = 24};
    TYPEDESC ref = {.vt = VT_I4}, result = {.vt = VT_I8};
    ELEMDESC params[3] = {0};
    params[0].tdesc.vt = VT_UI4;
    params[0].paramdesc.wParamFlags = PARAMFLAG_FIN;
    params[1].tdesc.vt = VT_PTR;
    params[1].tdesc.lptdesc = &ref;
    params[1].paramdesc.wParamFlags = PARAMFLAG_FIN | PARAMFLAG_FOUT;
    params[2].tdesc.vt = VT_PTR;
    params[2].tdesc.lptdesc = &result;
    params[2].paramdesc.wParamFlags = PARAMFLAG_FOUT | PARAMFLAG_FRETVAL;
    custom_function = (FUNCDESC){.lprgelemdescParam = params,
                                 .funckind = FUNC_PUREVIRTUAL,
                                 .invkind = INVOKE_FUNC,
                                 .callconv = CC_STDCALL,
                                 .cParams = 3,
                                 .oVft = 24};
    custom_function.elemdescFunc.tdesc.vt = VT_HRESULT;
    struct TypeMethods {
        IUnknownVtbl unknown;
        __typeof__(&compute_type) method;
    };
    struct TypeMethods methods = {{query_server, add_server, release_server}, compute_type};
    IUnknown object = {&methods.unknown};
    IRpcChannelBufferVtbl transport = {.AddRef = add_wire,
                                       .Release = release_wire,
                                       .GetBuffer = get_type_wire,
                                       .GetDestCtx = context,
                                       .SendReceive = send_type_wire,
                                       .FreeBuffer = free_wire};
    IRpcChannelBuffer loopback = {&transport};
    IRpcProxyBuffer *buffer = (void *)1;
    IUnknown *iface = (void *)1;
    params[0].tdesc.vt = VT_R8;
    CHECK(fn_CreateProxyFromTypeInfo(&custom_info, NULL, &test_id, &buffer, (void **)&iface) == E_NOTIMPL);
    CHECK(!iface && !buffer && function_drops == 1);
    params[0].tdesc.vt = VT_UI4;
    custom_function.oVft = 32;
    CHECK(fn_CreateStubFromTypeInfo(&custom_info, &test_id, &object, &integral_stub) == E_INVALIDARG);
    CHECK(!integral_stub && server_refs == 1 && function_drops == 2);
    custom_function.oVft = 24;
    CHECK(fn_CreateStubFromTypeInfo(&custom_info, &test_id, &object, &integral_stub) == S_OK &&
          server_refs == 2);
    CHECK(fn_CreateProxyFromTypeInfo(&custom_info, NULL, &test_id, &buffer, (void **)&iface) == S_OK);
    CHECK(info_refs == 1 && parent_refs == 1 && library_refs == 1);
    CHECK(attr_drops == 4 && parent_drops == 4 && function_drops == 4 && library_drops == 4);
    memset(&custom_attr, 0, sizeof(custom_attr));
    memset(&custom_function, 0, sizeof(custom_function));
    memset(params, 0, sizeof(params));
    void *unknown = NULL;
    CHECK(IRpcStubBuffer_QueryInterface(integral_stub, &unknown_id, &unknown) == S_OK &&
          unknown == integral_stub);
    CHECK(IUnknown_Release((IUnknown *)unknown) == 1);
    CHECK(IRpcProxyBuffer_Connect(buffer, &loopback) == S_OK && wire_refs == 2);
    const MIDL_STUBLESS_PROXY_INFO *metadata = ((const MIDL_STUBLESS_PROXY_INFO **)iface->lpVtbl)[-2];
    CHECK(metadata && metadata->pStubDesc->Version == 0x50002 && metadata->FormatStringOffset[3] == 0);
    BYTE *proc = (BYTE *)metadata->ProcFormatString;
    CHECK(proc[0] == 0x33 && proc[10] == 0x47 && proc[22] == 0x49);
    __typeof__(&compute_type) method = (void *)((void **)iface->lpVtbl)[3];
    ULONG initial_calls = calls, initial_frees = wire_frees;
    LONG b = -77;
    LONGLONG c = -1;
    proc[24] = 32;
    CHECK(method(iface, 0x76543210, &b, &c) == HRESULT_FROM_WIN32(RPC_X_BAD_STUB_DATA));
    CHECK(b == -77 && c == -1 && calls == initial_calls && wire_frees == initial_frees);
    proc[24] = 8;
    CHECK(method(iface, 0x76543210, &b, &c) == S_FALSE && b == -99 && c == HYPER_VALUE);
    CHECK(calls == initial_calls + 1 && wire_frees == initial_frees + 1 && wire_refs == 2 &&
          server_refs == 2);
    CHECK(IUnknown_Release(iface) == 1 && IRpcProxyBuffer_Release(buffer) == 0 && wire_refs == 1);
    CHECK(IRpcStubBuffer_Release(integral_stub) == 0 && server_refs == 1);
    integral_stub = NULL;
    return 0;
}

// Wine WIDL -m64 -t fixture from widl/rpc.idl
static const unsigned char rpc_typelib[] = {
    0x4d, 0x53, 0x46, 0x54, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x04, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x43, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x12, 0x00, 0x00,
    0x00, 0x67, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x18, 0x00, 0x00, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0xc8, 0x00, 0x00, 0x00, 0x50, 0x01, 0x00, 0x00, 0x2c, 0x01,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00,
    0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff,
    0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0x7c, 0x02, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0xff, 0xff,
    0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0xfc, 0x02, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff,
    0xff, 0x0f, 0x00, 0x00, 0x00, 0x8c, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x0f, 0x00, 0x00, 0x00, 0x8c, 0x05, 0x00, 0x00, 0x64, 0x01, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00,
    0x00, 0x00, 0xf0, 0x06, 0x00, 0x00, 0x38, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00,
    0x00, 0x28, 0x07, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00,
    0x38, 0x07, 0x00, 0x00, 0x54, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0x8c,
    0x07, 0x00, 0x00, 0x24, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0xff, 0xff,
    0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff,
    0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x00, 0x00, 0x23, 0x42, 0x00, 0x00,
    0xb0, 0x07, 0x00, 0x00, 0x80, 0x01, 0x00, 0x00, 0xc8, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x18, 0x00, 0x08, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x21, 0x21, 0x01, 0x00, 0x38, 0x08,
    0x00, 0x00, 0xd0, 0x00, 0x00, 0x00, 0xb0, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x48, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff,
    0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x23, 0x42, 0x02, 0x00, 0xbc, 0x08, 0x00, 0x00,
    0xf0, 0x00, 0x00, 0x00, 0xb0, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x78, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf4, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x01, 0x00, 0x28, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x78, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0x48, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x30, 0x00, 0x00, 0x00, 0x46,
    0x51, 0x45, 0x13, 0x7f, 0x86, 0xf2, 0x47, 0x95, 0xa0, 0x83, 0x57, 0xd2, 0x65, 0x02, 0x79, 0xfe, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x65, 0xba, 0x77, 0xde, 0x7c, 0x51, 0xd1, 0x11, 0xa2, 0xda, 0x00,
    0x00, 0xf8, 0x77, 0x3c, 0xe9, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x63, 0xba, 0x77, 0xde,
    0x7c, 0x51, 0xd1, 0x11, 0xa2, 0xda, 0x00, 0x00, 0xf8, 0x77, 0x3c, 0xe9, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0x64, 0xba, 0x77, 0xde, 0x7c, 0x51, 0xd1, 0x11, 0xa2, 0xda, 0x00, 0x00, 0xf8, 0x77,
    0x3c, 0xe9, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0xc8,
    0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xf4, 0x00, 0x00, 0x00, 0x50, 0x01,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x0c, 0x01, 0x00, 0x00, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xa8, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xcc, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x2c, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x58, 0x00, 0x00, 0x00, 0xb8, 0x00, 0x00, 0x00, 0x80,
    0x00, 0x00, 0x00, 0x94, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x18, 0x00, 0x00,
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x30, 0x01, 0x00,
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x20, 0x01, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x40, 0x01, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0x48, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x0a, 0x00, 0xc2, 0x57, 0x52, 0x70, 0x63, 0x48, 0x61, 0x72, 0x6e, 0x65, 0x73, 0x73, 0x57, 0x57, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x08, 0x38, 0x5b, 0x88, 0x49, 0x55, 0x6e, 0x6b, 0x6e, 0x6f,
    0x77, 0x6e, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0e, 0x00, 0xbe, 0x8e, 0x51, 0x75, 0x65,
    0x72, 0x79, 0x49, 0x6e, 0x74, 0x65, 0x72, 0x66, 0x61, 0x63, 0x65, 0x57, 0x57, 0x64, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0xff, 0x04, 0x38, 0x7f, 0xf5, 0x47, 0x55, 0x49, 0x44, 0x64, 0x00, 0x00, 0x00, 0xff,
    0xff, 0xff, 0xff, 0x05, 0x10, 0x40, 0x31, 0x44, 0x61, 0x74, 0x61, 0x31, 0x57, 0x57, 0x57, 0x64, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x05, 0x10, 0x41, 0x31, 0x44, 0x61, 0x74, 0x61, 0x32, 0x57, 0x57,
    0x57, 0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x10, 0x42, 0x31, 0x44, 0x61, 0x74, 0x61,
    0x33, 0x57, 0x57, 0x57, 0x64, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x05, 0x10, 0x43, 0x31, 0x44,
    0x61, 0x74, 0x61, 0x34, 0x57, 0x57, 0x57, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02, 0x00,
    0xa6, 0x5d, 0x69, 0x64, 0x57, 0x57, 0xff, 0xff, 0xff, 0xff, 0x6c, 0x00, 0x00, 0x00, 0x06, 0x00, 0xc1,
    0x2e, 0x6f, 0x62, 0x6a, 0x65, 0x63, 0x74, 0x57, 0x57, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x06, 0x00, 0xb5, 0xb8, 0x41, 0x64, 0x64, 0x52, 0x65, 0x66, 0x57, 0x57, 0x00, 0x00, 0x00, 0x00, 0xff,
    0xff, 0xff, 0xff, 0x07, 0x00, 0x6f, 0x61, 0x52, 0x65, 0x6c, 0x65, 0x61, 0x73, 0x65, 0x57, 0xc8, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x0b, 0x38, 0x12, 0x32, 0x49, 0x41, 0x72, 0x69, 0x74, 0x68, 0x6d,
    0x65, 0x74, 0x69, 0x63, 0x57, 0xc8, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x07, 0x00, 0x16, 0x0a,
    0x43, 0x6f, 0x6d, 0x62, 0x69, 0x6e, 0x65, 0x57, 0xff, 0xff, 0xff, 0xff, 0xe0, 0x00, 0x00, 0x00, 0x01,
    0x00, 0x6f, 0x10, 0x78, 0x57, 0x57, 0x57, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00,
    0x6c, 0x10, 0x79, 0x57, 0x57, 0x57, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x71,
    0x10, 0x7a, 0x57, 0x57, 0x57, 0xc8, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x05, 0x00, 0x13, 0x3e,
    0x52, 0x65, 0x73, 0x65, 0x74, 0x57, 0x57, 0x57, 0x1c, 0x00, 0xfe, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x1d,
    0x00, 0xff, 0x7f, 0x64, 0x00, 0x00, 0x00, 0x1a, 0x00, 0xff, 0x7f, 0x08, 0x00, 0x00, 0x00, 0x1a, 0x00,
    0x00, 0x40, 0x18, 0x00, 0x00, 0x80, 0x1a, 0x00, 0xfe, 0x7f, 0x18, 0x00, 0x00, 0x00, 0x1a, 0x00, 0x03,
    0x40, 0x03, 0x00, 0x03, 0x80, 0x1a, 0x00, 0x14, 0x40, 0x14, 0x00, 0x14, 0x80, 0x11, 0x00, 0x11, 0x80,
    0x01, 0x00, 0x08, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x3d, 0x00, 0x00,
    0x00, 0x43, 0x72, 0x65, 0x61, 0x74, 0x65, 0x64, 0x20, 0x62, 0x79, 0x20, 0x57, 0x49, 0x44, 0x4c, 0x20,
    0x76, 0x65, 0x72, 0x73, 0x69, 0x6f, 0x6e, 0x20, 0x31, 0x32, 0x2e, 0x30, 0x2d, 0x72, 0x63, 0x32, 0x20,
    0x61, 0x74, 0x20, 0x54, 0x75, 0x65, 0x20, 0x4a, 0x61, 0x6e, 0x20, 0x31, 0x39, 0x20, 0x30, 0x33, 0x3a,
    0x31, 0x34, 0x3a, 0x30, 0x37, 0x20, 0x32, 0x30, 0x33, 0x38, 0x0a, 0x57, 0x13, 0x00, 0xff, 0xff, 0xff,
    0x7f, 0x57, 0x57, 0x13, 0x00, 0x2b, 0x02, 0x00, 0x07, 0x57, 0x57, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x30, 0x00, 0x00, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x00, 0x00, 0x00, 0x4c, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00,
    0x30, 0x00, 0x00, 0x00, 0x19, 0x00, 0x19, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x6c, 0x00, 0x09,
    0x04, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0xa8, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0xb8, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x18, 0x00, 0x01,
    0x00, 0x13, 0x00, 0x13, 0x80, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x34, 0x00, 0x09, 0x04, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x18, 0x00, 0x02, 0x00, 0x13, 0x00, 0x13, 0x80, 0x00, 0x00, 0x00, 0x00, 0x10,
    0x00, 0x34, 0x00, 0x09, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x60, 0x01, 0x00,
    0x00, 0x60, 0x02, 0x00, 0x00, 0x60, 0x2c, 0x00, 0x00, 0x00, 0xcc, 0x00, 0x00, 0x00, 0xe0, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x30, 0x00, 0x00, 0x00, 0x48, 0x00, 0x00, 0x00, 0x50, 0x00, 0x00, 0x00,
    0x14, 0x00, 0x00, 0x00, 0x13, 0x00, 0x13, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x14, 0x00, 0x01, 0x00, 0x12, 0x00, 0x12, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x24, 0x00, 0x04, 0x00, 0x00, 0x00, 0x14, 0x00, 0x02, 0x00, 0x12, 0x00, 0x12, 0x80, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x24, 0x00, 0x06, 0x00, 0x00, 0x00, 0x14, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x38, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x01,
    0x00, 0x00, 0x40, 0x02, 0x00, 0x00, 0x40, 0x03, 0x00, 0x00, 0x40, 0x58, 0x00, 0x00, 0x00, 0x6c, 0x00,
    0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x94, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00,
    0x00, 0x28, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00,
    0x19, 0x00, 0x19, 0x80, 0x00, 0x00, 0x00, 0x00, 0x18, 0x00, 0x74, 0x00, 0x09, 0x44, 0x00, 0x00, 0x03,
    0x00, 0x00, 0x00, 0x13, 0x00, 0x13, 0x80, 0x20, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x28, 0x00,
    0x00, 0x00, 0x30, 0x01, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x30, 0x00, 0x00, 0x00, 0x40, 0x01, 0x00,
    0x00, 0x0a, 0x00, 0x00, 0x00, 0x24, 0x00, 0x01, 0x00, 0x19, 0x00, 0x19, 0x80, 0x00, 0x00, 0x00, 0x00,
    0x20, 0x00, 0x44, 0x00, 0x09, 0x04, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x13, 0x00, 0x13, 0x80, 0x20,
    0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x15, 0x00, 0x00, 0x00, 0x16, 0x00, 0x00, 0x00, 0x0c, 0x01,
    0x00, 0x00, 0x50, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00,
};

// Native oleaut32 ITypeInfo. This synthetic two-method WIDL library has
// one local IUnknown base. No registry or COM activation is involved.
static const GUID arithmetic_id = {
    0x5c5c5c5c, 0x5c5c, 0x5c5c, {0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c, 0x5c}};
static HRESULT WINAPI query_arithmetic(IUnknown *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &arithmetic_id, sizeof(*iid)) && memcmp(iid, &unknown_id, sizeof(*iid)))
        return E_NOINTERFACE;
    *out = self;
    add_server(self);
    return S_OK;
}
static HRESULT WINAPI reset_type(IUnknown *self, ULONG x) {
    (void)self;
    OBSERVE(server_refs == 3 && x == 0x76543210);
    ++calls;
    return E_FAIL;
}
static HRESULT WINAPI native_buffer(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, REFIID iid) {
    (void)self;
    OBSERVE(wire_refs == 3 && !memcmp(iid, &arithmetic_id, sizeof(*iid)));
    const UINT slot = msg->iMethod & 0x7fff;
    const BOOL client = msg->iMethod & 0x8000;
    OBSERVE(slot == 3 || slot == 4);
    OBSERVE(msg->cbBuffer == (slot == 4 ? 4u : client ? 8u : 20u));
    msg->Buffer = client ? wire_request : wire;
    return S_OK;
}
static HRESULT WINAPI native_send(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, ULONG *status) {
    OBSERVE(msg->Buffer == wire_request && wire_refs == 3);
    *status = 0;
    msg->iMethod &= 0x7fff;
    if (msg->iMethod == 3)
        OBSERVE(wire_request[0] == 0xffffffb376543210ULL);
    else
        OBSERVE((ULONG)wire_request[0] == 0x76543210);
    HRESULT hr = IRpcStubBuffer_Invoke(integral_stub, msg, self);
    OBSERVE(hr == S_OK && msg->Buffer == wire);
    return hr;
}
static HRESULT WINAPI native_free(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg) {
    (void)self;
    OBSERVE(wire_refs == 3 && msg->Buffer == wire && (msg->cbBuffer == 4 || msg->cbBuffer == 20));
    ++wire_frees;
    return S_OK;
}
static int native_library(const WCHAR *filename) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    __typeof__(&LoadTypeLibEx) load = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    CHECK(load);
    HANDLE h = CreateFileW(filename, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    BOOL saved = WriteFile(h, rpc_typelib, sizeof(rpc_typelib), &written, NULL);
    CHECK(CloseHandle(h) && saved && written == sizeof(rpc_typelib));
    ITypeLib *library = NULL;
    ITypeInfo *info = NULL;
    CHECK(load(filename, REGKIND_NONE, &library) == S_OK && library);
    CHECK(ITypeLib_GetTypeInfo(library, 2, &info) == S_OK && info);
    TYPEATTR *attr = NULL;
    CHECK(ITypeInfo_GetTypeAttr(info, &attr) == S_OK && attr && attr->cFuncs == 2 && attr->cbSizeVft == 40);
    CHECK(!memcmp(&arithmetic_id, &attr->guid, sizeof(arithmetic_id)));
    ITypeInfo_ReleaseTypeAttr(info, attr);
    struct Arithmetic {
        IUnknownVtbl unknown;
        __typeof__(&compute_type) combine;
        __typeof__(&reset_type) reset;
    };
    struct Arithmetic table = {{query_arithmetic, add_server, release_server}, compute_type, reset_type};
    IUnknown object = {&table.unknown};
    IRpcChannelBufferVtbl transport = {.AddRef = add_wire,
                                       .Release = release_wire,
                                       .GetBuffer = native_buffer,
                                       .GetDestCtx = context,
                                       .SendReceive = native_send,
                                       .FreeBuffer = native_free};
    IRpcChannelBuffer loopback = {&transport};
    IRpcProxyBuffer *buffer = NULL;
    IUnknown *iface = NULL;
    // A matching host vtable without a published object must be rejected.
    ITypeInfo unowned = {info->lpVtbl};
    CHECK(FAILED(fn_CreateProxyFromTypeInfo(&unowned, NULL, &arithmetic_id, &buffer, (void **)&iface)));
    CHECK(!buffer && !iface);
    HRESULT hr = fn_CreateProxyFromTypeInfo(info, NULL, &arithmetic_id, &buffer, (void **)&iface);
    if (hr != S_OK)
        fprintf(stderr, "native CreateProxyFromTypeInfo returned %08lx\n", (ULONG)hr);
    CHECK(hr == S_OK && buffer && iface);
    CHECK(fn_CreateStubFromTypeInfo(info, &arithmetic_id, &object, &integral_stub) == S_OK &&
          server_refs == 2);
    ITypeInfo_Release(info);
    ITypeLib_Release(library);
    CHECK(IRpcProxyBuffer_Connect(buffer, &loopback) == S_OK && wire_refs == 2);
    __typeof__(&compute_type) combine = (void *)((void **)iface->lpVtbl)[3];
    __typeof__(&reset_type) reset = (void *)((void **)iface->lpVtbl)[4];
    LONG left = -77;
    LONGLONG right = -1;
    ULONG initial_calls = calls, initial_frees = wire_frees;
    CHECK(combine(iface, 0x76543210, &left, &right) == S_FALSE && left == -99 && right == HYPER_VALUE);
    CHECK(reset(iface, 0x76543210) == E_FAIL);
    CHECK(calls == initial_calls + 2 && wire_frees == initial_frees + 2 && server_refs == 2 &&
          wire_refs == 2);
    CHECK(IUnknown_Release(iface) == 1 && IRpcProxyBuffer_Release(buffer) == 0 && wire_refs == 1);
    IRpcStubBuffer_Disconnect(integral_stub);
    CHECK(server_refs == 1 && IRpcStubBuffer_Release(integral_stub) == 0);
    integral_stub = NULL;
    return 0;
}
static int exercise_native_typeinfo(void) {
    WCHAR directory[MAX_PATH], filename[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, directory);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(directory, L"rpc", 0, filename));
    int result = native_library(filename);
    CHECK(DeleteFileW(filename));
    return result;
}

static volatile DWORD expected_exception;
static void *volatile caught_at;
static LONG CALLBACK catch_interface_error(EXCEPTION_POINTERS *p) {
    if (expected_exception && p->ExceptionRecord->ExceptionCode == expected_exception) {
        caught_at = p->ExceptionRecord->ExceptionAddress;
        expected_exception = 0;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}
static int exercise_interfaces(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    __typeof__(&CoInitializeEx) init = (void *)GetProcAddress(ole, "CoInitializeEx");
    __typeof__(&CoUninitialize) done = (void *)GetProcAddress(ole, "CoUninitialize");
    CHECK(init && done && SUCCEEDED(init(NULL, COINIT_MULTITHREADED)));
    void *trap = AddVectoredExceptionHandler(1, catch_interface_error);
    CHECK(trap);
    unsigned char fmt[18] = {0x2f, 0x5a}; // FC_IP, FC_CONSTANT_IID
    memcpy(fmt + 2, &test_id, sizeof(test_id));
    unsigned char bytes[74];
    memset(bytes, 0xa5, sizeof(bytes));
    RPC_MESSAGE msg = {.Buffer = bytes + 1, .BufferLength = 72};
    MIDL_STUB_MESSAGE state = {.RpcMsg = &msg,
                               .Buffer = bytes + 1,
                               .BufferStart = bytes + 1,
                               .BufferEnd = bytes + 73,
                               .MaxCount = 0x1234,
                               .dwDestContext = MSHCTX_INPROC};
    CHECK(server_refs == 1);
    state.BufferLength = 3;
    fn_NdrInterfacePointerBufferSize(&state, (BYTE *)&server, fmt);
    CHECK(state.BufferLength == 75 && server_refs == 1);
    state.dwDestContext = MSHCTX_DIFFERENTMACHINE;
    expected_exception = RPC_S_CANNOT_SUPPORT;
    fn_NdrInterfacePointerBufferSize(&state, (BYTE *)&server, fmt);
    CHECK(!expected_exception && caught_at == (void *)fn_NdrInterfacePointerBufferSize);
    CHECK(state.BufferLength == 75 && server_refs == 1);
    state.dwDestContext = MSHCTX_INPROC;
    state.BufferLength = 71;
    expected_exception = RPC_X_BAD_STUB_DATA;
    fn_NdrInterfacePointerMarshall(&state, (BYTE *)&server, fmt);
    CHECK(!expected_exception && caught_at == (void *)fn_NdrInterfacePointerMarshall);
    CHECK(state.Buffer == state.BufferStart && bytes[1] == 0xa5 && server_refs == 1);
    state.BufferLength = 72;
    CHECK(fn_NdrInterfacePointerMarshall(&state, (BYTE *)&server, fmt) == NULL);
    CHECK(state.Buffer == state.BufferEnd && !state.MaxCount && server_refs == 2);
    CHECK(bytes[0] == 0xa5 && bytes[73] == 0xa5 && bytes[1] == 68);
    CHECK(!memcmp(bytes + 5, "MEOW", 4) && !memcmp(bytes + 13, &test_id, sizeof(test_id)));
    state.IsClient = 1;
    state.Buffer = state.BufferStart;
    IUnknown *output = &server;
    CHECK(IUnknown_AddRef(output) == 3);
    bytes[1] = 67;
    expected_exception = RPC_X_BAD_STUB_DATA;
    fn_NdrInterfacePointerUnmarshall(&state, (BYTE **)&output, fmt, 1);
    CHECK(!expected_exception && caught_at == (void *)fn_NdrInterfacePointerUnmarshall);
    CHECK(state.Buffer == state.BufferStart && output == &server && server_refs == 3);
    bytes[1] = 68;
    CHECK(!fn_NdrInterfacePointerUnmarshall(&state, (BYTE **)&output, fmt, 1));
    CHECK(state.Buffer == state.BufferEnd && output == &server && server_refs == 2);
    fn_NdrInterfacePointerFree(&state, (BYTE *)output, fmt);
    CHECK(server_refs == 1);
    state.Buffer = state.BufferStart;
    state.BufferLength = 0;
    fn_NdrInterfacePointerBufferSize(&state, NULL, NULL);
    CHECK(state.BufferLength == 4 && !fn_NdrInterfacePointerMarshall(&state, NULL, NULL));
    CHECK(state.Buffer == state.BufferStart + 4 && !memcmp(bytes + 1, "\0\0\0\0", 4));
    state.Buffer = state.BufferStart;
    CHECK(IUnknown_AddRef(output) == 2);
    CHECK(!fn_NdrInterfacePointerUnmarshall(&state, (BYTE **)&output, NULL, 0));
    CHECK(!output && state.Buffer == state.BufferStart + 4 && server_refs == 1);
    unsigned char dynamic[] = {0x2f, 0x5c, 0x2b, 0, 8, 0, 5, 0};
    ULONG_PTR slots[2] = {0, (ULONG_PTR)&test_id};
    state.StackTop = (unsigned char *)slots;
    state.CorrDespIncrement = 2;
    state.dwDestContext = MSHCTX_CROSSCTX;
    state.BufferLength = 0;
    state.Buffer = state.BufferStart;
    fn_NdrInterfacePointerBufferSize(&state, (BYTE *)&server, dynamic);
    CHECK(state.BufferLength == 72 && state.MaxCount == slots[1]);
    substitute_iid = &slots[1];
    expected_exception = RPC_X_BAD_STUB_DATA;
    fn_NdrInterfacePointerMarshall(&state, (BYTE *)&server, dynamic);
    CHECK(!expected_exception && caught_at == (void *)fn_NdrInterfacePointerMarshall);
    CHECK(!substitute_iid && slots[1] == (ULONG_PTR)&unknown_id && server_refs == 1);
    CHECK(state.Buffer == state.BufferStart && bytes[1] == 0);
    slots[1] = (ULONG_PTR)&test_id;
    CHECK(!fn_NdrInterfacePointerMarshall(&state, (BYTE *)&server, dynamic));
    CHECK(state.Buffer == state.BufferEnd && !state.MaxCount && server_refs == 2);
    state.Buffer = state.BufferStart;
    CHECK(!fn_NdrInterfacePointerUnmarshall(&state, (BYTE **)&output, dynamic, 0));
    CHECK(output == &server && server_refs == 2 && state.Buffer == state.BufferEnd);
    fn_NdrInterfacePointerFree(&state, (BYTE *)output, dynamic);
    CHECK(server_refs == 1);
    CHECK(RemoveVectoredExceptionHandler(trap));
    done();
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    CHECK(dll);
#define BIND(name)                                  \
    fn_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(fn_##name);
    RPC_METHODS(BIND)
    CINTERFACE_PROXY_VTABLE(4)
    generated_proxy = {
        {&test_id},
        {fn_IUnknown_QueryInterface_Proxy, fn_IUnknown_AddRef_Proxy, fn_IUnknown_Release_Proxy, proxy_call}};
    PRPC_STUB_FUNCTION functions[] = {NULL, NULL, NULL, dispatch};
    CInterfaceStubVtbl generated_stub = {{&test_id, NULL, 4, functions}, {.Release = release_stub}};
    PCInterfaceProxyVtblList proxies[] = {(PCInterfaceProxyVtblList)&generated_proxy, NULL};
    PCInterfaceStubVtblList stubs[] = {&generated_stub, NULL};
    PCInterfaceName names[] = {"ITest", NULL};
    ProxyFileInfo info = {proxies, stubs, names, NULL, lookup_id, 1, 1, NULL, 0, 0, 0};
    const ProxyFileInfo *files[] = {&info, NULL};
    IPSFactoryBuffer *psf = (void *)1;
    HRESULT miss = fn_NdrDllGetClassObject(&factory_id, &factory_id, (void **)&psf, files, NULL, &factory);
    if (miss != CLASS_E_CLASSNOTAVAILABLE) {
        fprintf(stderr,
                "factory miss hr=%08lx factory=%p psf=%p unknown=%p module=%p lookup=%p dispatch=%p\n",
                (unsigned long)miss, (void *)factory.lpVtbl, (void *)psf,
                (void *)fn_IUnknown_QueryInterface_Proxy, (void *)dll, (void *)lookup_id, (void *)dispatch);
    }
    CHECK(miss == CLASS_E_CLASSNOTAVAILABLE);
    CHECK(!psf && fn_NdrDllCanUnloadNow(&factory) == S_OK);
    CHECK(fn_NdrDllGetClassObject(&test_id, &factory_id, (void **)&psf, files, NULL, &factory) == S_OK);
    CHECK(psf == (IPSFactoryBuffer *)&factory && fn_NdrDllCanUnloadNow(&factory) == S_FALSE);
    CHECK(generated_stub.Vtbl.Connect == fn_CStdStubBuffer_Connect &&
          generated_stub.Vtbl.Disconnect == fn_CStdStubBuffer_Disconnect);
    CHECK(generated_stub.Vtbl.Invoke == fn_CStdStubBuffer_Invoke &&
          generated_stub.Vtbl.Release == release_stub);
    CHECK(generated_stub.Vtbl.DebugServerQueryInterface == fn_CStdStubBuffer_DebugServerQueryInterface);
    CHECK(generated_stub.Vtbl.DebugServerRelease == fn_CStdStubBuffer_DebugServerRelease);
    CHECK(IPSFactoryBuffer_CreateStub(psf, &test_id, &server, &stub) == S_OK && server_refs == 2);
    void *held = NULL;
    CHECK(IRpcStubBuffer_DebugServerQueryInterface(stub, &held) == S_OK && held == &server &&
          server_refs == 3);
    IRpcStubBuffer_Disconnect(stub);
    IRpcStubBuffer_DebugServerRelease(stub, held);
    CHECK(server_refs == 1 && IRpcStubBuffer_Connect(stub, &server) == S_OK && server_refs == 2);
    IUnknown *iface = NULL;
    CHECK(IPSFactoryBuffer_CreateProxy(psf, NULL, &test_id, &proxy, (void **)&iface) == S_OK);
    CHECK(IUnknown_QueryInterface(iface, &test_id, &held) == S_OK && held == iface);
    BYTE marshaled[] = {0xab, 3, 0, 0, 0, 6, 7, 8, 0xba};
    MIDL_STUB_MESSAGE skip = {0};
    skip.MemorySize = 17;
    skip.BufferStart = skip.Buffer = marshaled + 1;
    skip.BufferEnd = marshaled + 8;
    CHECK(fn_NdrInterfacePointerMemorySize(&skip, NULL) == 21 && skip.Buffer == skip.BufferEnd);
    fn_NdrInterfacePointerFree(&skip, held, NULL);
    CHECK(marshaled[0] == 0xab && marshaled[8] == 0xba && skip.MemorySize == 21);
    CHECK(IUnknown_AddRef(iface) == 3 && IUnknown_Release(iface) == 2);
    CHECK(IRpcProxyBuffer_Connect(proxy, &channel) == S_OK && channel_refs == 2);
    CHECK(IRpcChannelBuffer_Release(&channel) == 1);
    ULONG output = 0;
    CHECK(!((TestMethod)((void **)iface->lpVtbl)[3])(iface, 23, &output));
    CHECK(output == 47 && buffer_calls == 2 && sends == 1 && contexts == 2 && frees == 1);
    IRpcStubBuffer_Disconnect(stub);
    CHECK(IRpcStubBuffer_Release(stub) == 0 && server_refs == 1);

    IRpcStubBufferVtbl base_vtable = {.Invoke = base_invoke, .Release = release_base};
    IRpcStubBuffer base = {&base_vtable};
    struct Delegating {
        void *reserved;
        IRpcStubBuffer *base;
        CStdStubBuffer inner;
    };
    struct Delegating *delegate = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*delegate));
    CHECK(delegate);
    delegate->base = &base;
    delegate->inner.RefCount = 2;
    IRpcStubBuffer *inner = (IRpcStubBuffer *)&delegate->inner;
    RPC_MESSAGE payload = {.ProcNum = 7};
    DWORD phase = 123;
    fn_NdrStubForwardingFunction(inner, &channel, &payload, &phase);
    CHECK(forwards == 1 && payload.ProcNum == 9 && phase == 123);
    CHECK(IPSFactoryBuffer_AddRef(psf) == 2);
    CHECK(fn_NdrCStdStubBuffer2_Release(inner, psf) == 1 && releases == 0);
    CHECK(fn_NdrCStdStubBuffer2_Release(inner, psf) == 0 && releases == 1);
    CHECK(IPSFactoryBuffer_Release(psf) == 0 && fn_NdrDllCanUnloadNow(&factory) == S_OK);
    INTERPRETER_METHODS(BIND)
    BIND(NdrpClientCall2)
    CHECK(!exercise_interpreter());
    CHECK(!exercise_interfaces());
    CHECK(!exercise_records());
    BIND(CreateProxyFromTypeInfo)
    BIND(CreateStubFromTypeInfo)
    CHECK(!exercise_typeinfo());
    CHECK(!exercise_native_typeinfo());
    if (failure)
        fprintf(stderr, "callback failure at line %d\n", failure);
    CHECK(!failure);
    puts("PASS rpc_com");
    return 0;
}
