// Dynamic Win64 guest test for verified guest-local combase.dll exports:
//   NdrOleDllGetClassObject        (#529, RVA 0x0ea6f0)
//   NdrExtStubInitialize           (#528, RVA 0x1139a0)
//   RoReportCapabilityCheckFailure (#557, RVA 0x1e6cc0)
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <rpcproxy.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifndef RPC_X_BAD_STUB_DATA
#define RPC_X_BAD_STUB_DATA 1783UL
#endif
#ifndef RPC_X_WRONG_STUB_VERSION
#define RPC_X_WRONG_STUB_VERSION 1829UL
#endif
#ifndef ERROR_INVALID_SID
#define ERROR_INVALID_SID 1337UL
#endif
#ifndef CLASS_E_CLASSNOTAVAILABLE
#define CLASS_E_CLASSNOTAVAILABLE ((HRESULT)0x80040111L)
#endif
#ifndef RO_ERROR_REPORTING_USESETERRORINFO
#define RO_ERROR_REPORTING_USESETERRORINFO 0x4U
#endif
#ifndef RO_ERROR_REPORTING_SUPPRESSSETERRORINFO
#define RO_ERROR_REPORTING_SUPPRESSSETERRORINFO 0x8U
#endif

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(CStdPSFactoryBuffer) == 32, "Win64 CStdPSFactoryBuffer size including Filler1");
_Static_assert(offsetof(RPC_MESSAGE, Buffer) == 16, "RPC_MESSAGE.Buffer offset");
_Static_assert(offsetof(RPC_MESSAGE, BufferLength) == 24, "RPC_MESSAGE.BufferLength offset");
_Static_assert(offsetof(MIDL_STUB_DESC, Version) == 0x4c, "MIDL_STUB_DESC.Version offset");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, dwDestContext) == 0xc4, "MIDL_STUB_MESSAGE.dwDestContext offset");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pvDestContext) == 0xc8, "MIDL_STUB_MESSAGE.pvDestContext offset");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pRpcChannelBuffer) == 0xe0, "MIDL_STUB_MESSAGE.pRpcChannelBuffer offset");
_Static_assert(offsetof(IRpcChannelBufferVtbl, GetDestCtx) == 0x30, "IRpcChannelBufferVtbl.GetDestCtx offset");

typedef HRESULT (WINAPI *ndr_ole_dll_gco_fn)(
    const CLSID *, const IID *, void **, const ProxyFileInfo **, const CLSID *, CStdPSFactoryBuffer *);
typedef void (WINAPI *ndr_ext_stub_init_fn)(
    PRPC_MESSAGE, PMIDL_STUB_MESSAGE, PMIDL_STUB_DESC, IRpcChannelBuffer *);
typedef BOOL (WINAPI *ro_report_cap_fn)(HRESULT, UINT, LPCWSTR, PSID);

typedef HRESULT (WINAPI *ndr_can_unload_fn)(CStdPSFactoryBuffer *);
typedef ULONG (WINAPI *ndr_stub_release_fn)(IRpcStubBuffer *, IPSFactoryBuffer *);
typedef HRESULT (WINAPI *get_rei_fn)(void **);
typedef void (WINAPI *ro_clear_err_fn)(void);
typedef HRESULT (WINAPI *ro_set_flags_fn)(UINT32);
typedef HRESULT (WINAPI *ro_resolve_ref_fn)(LPCWSTR, void **);
typedef void (WINAPI *sys_free_bstr_fn)(WCHAR *);
typedef BOOL (WINAPI *alloc_sid_fn)(
    PSID_IDENTIFIER_AUTHORITY, BYTE, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, PSID *);
typedef PVOID (WINAPI *free_sid_fn)(PSID);

typedef HRESULT (WINAPI *rei_get_details_fn)(void *, WCHAR **, HRESULT *, WCHAR **, WCHAR **);
typedef HRESULT (WINAPI *rei_get_ref_fn)(void *, WCHAR **);
typedef ULONG (WINAPI *unk_release_fn)(void *);

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name)

/* --- Vectored exception handler for NdrExtStubInitialize exception checks --- */
static volatile DWORD g_expected_exc = 0;
static void *volatile g_caught_addr = NULL;

static LONG CALLBACK catch_rpc_exc(EXCEPTION_POINTERS *ep) {
    if (g_expected_exc && ep->ExceptionRecord->ExceptionCode == g_expected_exc) {
        g_caught_addr = ep->ExceptionRecord->ExceptionAddress;
        g_expected_exc = 0;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

#define EXPECT_EXC(fn, code, call_expr) do { \
    g_expected_exc = (code); \
    g_caught_addr = NULL; \
    call_expr; \
    CHECK(g_expected_exc == 0 && g_caught_addr == (void *)(fn)); \
} while (0)

/* --- Test fixtures for NdrOleDllGetClassObject --- */
static const GUID G_IID_IUNKNOWN = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IPSFACTORY = {
    0xd5f569d0, 0x593b, 0x101a, { 0xb5, 0x69, 0x08, 0x00, 0x2b, 0x2d, 0xbf, 0x7a }
};
static const GUID G_IID_SAMPLE = {
    0x71ffe092, 0x4809, 0x467a, { 0x96, 0x0a, 0x82, 0x3a, 0xd2, 0x58, 0xc0, 0x52 }
};
static const GUID G_CLSID_EXPLICIT = {
    0x10203040, 0x5060, 0x7080, { 0x90, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x52 }
};
static const GUID G_IID_LINEAR = {
    0xbbbb0000, 0x0000, 0x0000, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x52 }
};
static const GUID G_IID_MISSING = {
    0xffffffff, 0xffff, 0xffff, { 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff }
};

static CStdPSFactoryBuffer g_default_factory;
static ndr_stub_release_fn g_pNdrCStdStubBuffer_Release = NULL;

static ULONG WINAPI sample_stub_release(IRpcStubBuffer *self) {
    return g_pNdrCStdStubBuffer_Release(self, (IPSFactoryBuffer *)&g_default_factory);
}

static int WINAPI sample_iid_lookup(const IID *id, int *index) {
    if (memcmp(id, &G_IID_SAMPLE, sizeof(G_IID_SAMPLE)) == 0) {
        *index = 0;
        return 1;
    }
    return 0;
}

typedef struct {
    const void *pStublessProxyInfo;
    const GUID *piid;
} TestProxyHdr;

typedef struct {
    const GUID *piid;
} TestStubHdr;

typedef struct {
    const void *const *pProxyVtblList;
    const void *const *pStubVtblList;
    const void *pNamesArray;
    const void *pDelegatedIIDs;
    void *pIIDLookupRtn;
    USHORT TableSize;
    USHORT TableVersion;
    const void *pAsyncIIDLookup;
    LONG_PTR Filler2;
    LONG_PTR Filler3;
    LONG_PTR Filler4;
} TestProxyFileInfo;

typedef struct CustomFactory CustomFactory;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(CustomFactory *, const IID *, void **);
    ULONG (WINAPI *AddRef)(CustomFactory *);
    ULONG (WINAPI *Release)(CustomFactory *);
} CustomFactoryVtbl;

struct CustomFactory {
    const CustomFactoryVtbl *lpVtbl;
    ULONG refs;
    ULONG qi_calls;
};

static HRESULT WINAPI custom_qi(CustomFactory *self, const IID *riid, void **ppv) {
    self->qi_calls++;
    if (!ppv) return E_POINTER;
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0 ||
        memcmp(riid, &G_IID_IPSFACTORY, sizeof(GUID)) == 0) {
        self->refs++;
        memcpy(ppv, &self, sizeof(self));
        return S_OK;
    }
    void *z = NULL;
    memcpy(ppv, &z, sizeof(z));
    return E_NOINTERFACE;
}

static ULONG WINAPI custom_addref(CustomFactory *self) {
    return ++self->refs;
}

static ULONG WINAPI custom_release(CustomFactory *self) {
    return --self->refs;
}

static const CustomFactoryVtbl g_custom_vtbl = {
    custom_qi, custom_addref, custom_release
};

/* --- Test fixtures for NdrExtStubInitialize --- */
typedef struct {
    const IRpcChannelBufferVtbl *lpVtbl;
    ULONG get_dest_ctx_calls;
    DWORD dest_ctx;
    void *dest_data;
} TestChannel;

static HRESULT WINAPI chan_qi(IRpcChannelBuffer *self, REFIID riid, void **ppv) {
    (void)self; (void)riid;
    if (ppv) *ppv = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI chan_addref(IRpcChannelBuffer *self) { (void)self; return 2; }
static ULONG WINAPI chan_release(IRpcChannelBuffer *self) { (void)self; return 1; }
static HRESULT WINAPI chan_notimpl_buf(IRpcChannelBuffer *self, RPCOLEMESSAGE *m, REFIID r) {
    (void)self; (void)m; (void)r; return E_NOTIMPL;
}
static HRESULT WINAPI chan_notimpl_sr(IRpcChannelBuffer *self, RPCOLEMESSAGE *m, ULONG *s) {
    (void)self; (void)m; (void)s; return E_NOTIMPL;
}
static HRESULT WINAPI chan_notimpl_free(IRpcChannelBuffer *self, RPCOLEMESSAGE *m) {
    (void)self; (void)m; return E_NOTIMPL;
}
static HRESULT WINAPI chan_get_dest_ctx(IRpcChannelBuffer *self, DWORD *pdw, void **ppv) {
    TestChannel *c = (TestChannel *)self;
    c->get_dest_ctx_calls++;
    memcpy(pdw, &c->dest_ctx, sizeof(c->dest_ctx));
    memcpy(ppv, &c->dest_data, sizeof(c->dest_data));
    return S_OK;
}
static HRESULT WINAPI chan_is_connected(IRpcChannelBuffer *self) {
    (void)self; return S_OK;
}

static const IRpcChannelBufferVtbl g_test_chan_vtbl = {
    chan_qi,
    chan_addref,
    chan_release,
    chan_notimpl_buf,
    chan_notimpl_sr,
    chan_notimpl_free,
    chan_get_dest_ctx,
    chan_is_connected
};

int main(void) {
    HMODULE combase = LoadLibraryA("combase.dll");
    HMODULE rpcrt4 = LoadLibraryA("rpcrt4.dll");
    HMODULE oleaut32 = LoadLibraryA("oleaut32.dll");
    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    CHECK(combase && rpcrt4 && oleaut32 && advapi32);

    GET(combase, ndr_ole_dll_gco_fn, NdrOleDllGetClassObject);
    GET(combase, ndr_ext_stub_init_fn, NdrExtStubInitialize);
    GET(combase, ro_report_cap_fn, RoReportCapabilityCheckFailure);
    GET(combase, get_rei_fn, GetRestrictedErrorInfo);
    GET(combase, ro_clear_err_fn, RoClearError);
    GET(combase, ro_set_flags_fn, RoSetErrorReportingFlags);
    GET(combase, ro_resolve_ref_fn, RoResolveRestrictedErrorInfoReference);

    GET(rpcrt4, ndr_can_unload_fn, NdrDllCanUnloadNow);
    g_pNdrCStdStubBuffer_Release =
        (ndr_stub_release_fn)(void *)GetProcAddress(rpcrt4, "NdrCStdStubBuffer_Release");
    CHECK(g_pNdrCStdStubBuffer_Release);

    GET(oleaut32, sys_free_bstr_fn, SysFreeString);
    GET(advapi32, alloc_sid_fn, AllocateAndInitializeSid);
    GET(advapi32, free_sid_fn, FreeSid);

    PVOID veh = AddVectoredExceptionHandler(1, catch_rpc_exc);
    CHECK(veh != NULL);

    /* =======================================================================
     * 1. NdrOleDllGetClassObject (#529)
     * ======================================================================= */
    {
        /* 1a. Blank CStdPSFactoryBuffer -> full rpcrt4 IPSFactoryBuffer init + CreateProxy. */
        static const BYTE proc_fmt[] = {
            0x33, 0x64, 3, 0, 24, 0, 4, 0, 4, 0, 4, 2,
            0x48, 0, 8, 0, 9, 0, 0x70, 0, 16, 0, 8, 0
        };
        unsigned short offsets[4] = { 0, 0, 0, 0 };
        MIDL_STUB_DESC stub_desc;
        memset(&stub_desc, 0, sizeof(stub_desc));
        stub_desc.Version = 0x50002;
        MIDL_SERVER_INFO server_info;
        memset(&server_info, 0, sizeof(server_info));
        server_info.pStubDesc = &stub_desc;
        server_info.ProcString = proc_fmt;
        server_info.FmtStringOffset = offsets;
        MIDL_STUBLESS_PROXY_INFO proxy_info;
        memset(&proxy_info, 0, sizeof(proxy_info));
        proxy_info.pStubDesc = &stub_desc;
        proxy_info.ProcFormatString = proc_fmt;
        proxy_info.FormatStringOffset = offsets;

        struct {
            const MIDL_STUBLESS_PROXY_INFO *info;
            const IID *id;
            void *slots[4];
        } proxy_vtbl = {
            &proxy_info,
            &G_IID_SAMPLE,
            {
                (void *)GetProcAddress(rpcrt4, "IUnknown_QueryInterface_Proxy"),
                (void *)GetProcAddress(rpcrt4, "IUnknown_AddRef_Proxy"),
                (void *)GetProcAddress(rpcrt4, "IUnknown_Release_Proxy"),
                (void *)(INT_PTR)-1
            }
        };
        CHECK(proxy_vtbl.slots[0] && proxy_vtbl.slots[1] && proxy_vtbl.slots[2]);

        CInterfaceStubVtbl stub_vtbl;
        memset(&stub_vtbl, 0, sizeof(stub_vtbl));
        stub_vtbl.header.piid = &G_IID_SAMPLE;
        stub_vtbl.header.pServerInfo = &server_info;
        stub_vtbl.header.DispatchTableCount = 4;
        stub_vtbl.Vtbl.Release = sample_stub_release;

        PCInterfaceProxyVtblList proxies[] = { (PCInterfaceProxyVtblList)&proxy_vtbl, NULL };
        PCInterfaceStubVtblList stubs[] = { &stub_vtbl, NULL };
        PCInterfaceName names[] = { "ISample52", NULL };
        ProxyFileInfo pfi = { proxies, stubs, names, NULL, sample_iid_lookup, 1, 2, NULL, 0, 0, 0 };
        const ProxyFileInfo *files[] = { &pfi, NULL };

        memset(&g_default_factory, 0, sizeof(g_default_factory));

        /* Validation checks. */
        void *out = (void *)(ULONG_PTR)0xdead;
        CHECK(pNdrOleDllGetClassObject(&G_IID_SAMPLE, &G_IID_IPSFACTORY, NULL, files, NULL, &g_default_factory) == E_POINTER);
        CHECK(pNdrOleDllGetClassObject(NULL, &G_IID_IPSFACTORY, &out, files, NULL, &g_default_factory) == E_INVALIDARG);
        CHECK(out == NULL);

        /* First call initializes g_default_factory and returns IPSFactoryBuffer. */
        IPSFactoryBuffer *psf = NULL;
        CHECK(pNdrOleDllGetClassObject(&G_IID_SAMPLE, &G_IID_IPSFACTORY, (void **)&psf, files, NULL, &g_default_factory) == S_OK);
        CHECK(psf == (IPSFactoryBuffer *)&g_default_factory);
        CHECK(pNdrDllCanUnloadNow(&g_default_factory) == S_FALSE);

        /* CreateProxy succeeds through the factory initialized by NdrOleDllGetClassObject. */
        IRpcProxyBuffer *proxy_buf = NULL;
        void *proxy_iface = NULL;
        CHECK(psf->lpVtbl->CreateProxy(psf, NULL, &G_IID_SAMPLE, &proxy_buf, &proxy_iface) == S_OK);
        CHECK(proxy_buf != NULL && proxy_iface != NULL);
        CHECK(((IUnknown *)proxy_iface)->lpVtbl->Release((IUnknown *)proxy_iface) == 1);
        CHECK(proxy_buf->lpVtbl->Release(proxy_buf) == 0);

        /* Second call on initialized default factory increments RefCount. */
        IUnknown *psf_unk = NULL;
        CHECK(pNdrOleDllGetClassObject(&G_IID_SAMPLE, &G_IID_IUNKNOWN, (void **)&psf_unk, files, NULL, &g_default_factory) == S_OK);
        CHECK(psf_unk == (IUnknown *)&g_default_factory);

        /* Unmatched CLSID returns CLASS_E_CLASSNOTAVAILABLE and clears *ppv. */
        out = (void *)(ULONG_PTR)0xbeef;
        CHECK(pNdrOleDllGetClassObject(&G_IID_MISSING, &G_IID_IPSFACTORY, &out, files, NULL, &g_default_factory) == CLASS_E_CLASSNOTAVAILABLE);
        CHECK(out == NULL);

        CHECK(psf_unk->lpVtbl->Release(psf_unk) == 1);
        CHECK(psf->lpVtbl->Release(psf) == 0);
        CHECK(pNdrDllCanUnloadNow(&g_default_factory) == S_OK);

        /* 1b. Pre-initialized custom IPSFactoryBuffer: binary (-1), linear (NULL), pclsid, odd-aligned. */
        GUID sorted_iids[10];
        TestProxyHdr proxy_hdrs[10];
        const void *proxy_ptrs[11];
        for (int i = 0; i < 10; ++i) {
            BYTE b[16];
            memset(b, 0, sizeof(b));
            b[0] = (BYTE)(i * 10 + 1);
            b[15] = 0x52;
            memcpy(&sorted_iids[i], b, 16);
            proxy_hdrs[i].pStublessProxyInfo = NULL;
            proxy_hdrs[i].piid = &sorted_iids[i];
            proxy_ptrs[i] = &proxy_hdrs[i];
        }
        proxy_ptrs[10] = NULL;

        TestProxyFileInfo pfi_bin;
        memset(&pfi_bin, 0, sizeof(pfi_bin));
        pfi_bin.pProxyVtblList = proxy_ptrs;
        pfi_bin.pIIDLookupRtn = (void *)(INT_PTR)-1;
        pfi_bin.TableSize = 10;
        pfi_bin.TableVersion = 2;

        TestProxyHdr lin_proxy = { NULL, &G_IID_LINEAR };
        TestStubHdr lin_stub = { &G_IID_LINEAR };
        const void *lin_proxies[2] = { &lin_proxy, NULL };
        const void *lin_stubs[2] = { &lin_stub, NULL };
        TestProxyFileInfo pfi_lin;
        memset(&pfi_lin, 0, sizeof(pfi_lin));
        pfi_lin.pProxyVtblList = lin_proxies;
        pfi_lin.pStubVtblList = lin_stubs;
        pfi_lin.pIIDLookupRtn = NULL;
        pfi_lin.TableSize = 1;
        pfi_lin.TableVersion = 1;

        const ProxyFileInfo *custom_files[3] = {
            (const ProxyFileInfo *)&pfi_bin,
            (const ProxyFileInfo *)&pfi_lin,
            NULL
        };
        CustomFactory cf = { &g_custom_vtbl, 1, 0 };

        /* Odd-aligned rclsid, riid, ppv with guard sentinels. */
        BYTE raw_clsid[18], raw_iid[18], raw_ppv[10];
        memset(raw_clsid, 0xAA, sizeof(raw_clsid));
        memset(raw_iid, 0xBB, sizeof(raw_iid));
        memset(raw_ppv, 0xCC, sizeof(raw_ppv));
        memcpy(raw_clsid + 1, &sorted_iids[7], 16);
        memcpy(raw_iid + 1, &G_IID_IPSFACTORY, 16);

        CHECK(pNdrOleDllGetClassObject(
            (const CLSID *)(raw_clsid + 1),
            (const IID *)(raw_iid + 1),
            (void **)(raw_ppv + 1),
            custom_files,
            NULL,
            (CStdPSFactoryBuffer *)&cf) == S_OK);
        CHECK(raw_ppv[0] == 0xCC && raw_ppv[9] == 0xCC);
        void *got = NULL;
        memcpy(&got, raw_ppv + 1, sizeof(got));
        CHECK(got == &cf && cf.qi_calls == 1 && cf.refs == 2);
        CHECK(cf.lpVtbl->Release(&cf) == 1);

        /* Linear scan match + explicit pclsid match. */
        got = NULL;
        CHECK(pNdrOleDllGetClassObject(&G_IID_LINEAR, &G_IID_IUNKNOWN, &got, custom_files, NULL, (CStdPSFactoryBuffer *)&cf) == S_OK);
        CHECK(got == &cf && cf.refs == 2);
        CHECK(cf.lpVtbl->Release(&cf) == 1);

        got = NULL;
        CHECK(pNdrOleDllGetClassObject(&G_CLSID_EXPLICIT, &G_IID_IUNKNOWN, &got, custom_files, &G_CLSID_EXPLICIT, (CStdPSFactoryBuffer *)&cf) == S_OK);
        CHECK(got == &cf && cf.refs == 2);
        CHECK(cf.lpVtbl->Release(&cf) == 1);

        /* E_NOINTERFACE clears *ppv. */
        got = (void *)(ULONG_PTR)0x1234;
        CHECK(pNdrOleDllGetClassObject(&G_IID_LINEAR, &G_IID_MISSING, &got, custom_files, NULL, (CStdPSFactoryBuffer *)&cf) == E_NOINTERFACE);
        CHECK(got == NULL);

        /* Forged non-executable vtable slot 0 is rejected cleanly. */
        BYTE rw_code[16];
        memset(rw_code, 0xC3, sizeof(rw_code));
        void *bad_vtbl[3] = { rw_code, rw_code, rw_code };
        void *forged_factory[3] = { bad_vtbl, (void *)1, NULL };
        got = (void *)(ULONG_PTR)0x5678;
        CHECK(pNdrOleDllGetClassObject(&G_IID_LINEAR, &G_IID_IUNKNOWN, &got, custom_files, NULL, (CStdPSFactoryBuffer *)forged_factory) == E_INVALIDARG);
        CHECK(got == NULL);
    }

    /* =======================================================================
     * 2. NdrExtStubInitialize (#528)
     * ======================================================================= */
    {
        TestChannel chan = { &g_test_chan_vtbl, 0, MSHCTX_INPROC, (void *)(ULONG_PTR)0x12345678ULL };
        BYTE payload[8] = { 1, 2, 3, 4, 5, 6, 7, 8 };

        BYTE raw_msg[sizeof(RPC_MESSAGE) + 2];
        BYTE raw_stub[sizeof(MIDL_STUB_MESSAGE) + 2];
        BYTE raw_desc[sizeof(MIDL_STUB_DESC) + 2];
        memset(raw_msg, 0x5A, sizeof(raw_msg));
        memset(raw_stub, 0xA5, sizeof(raw_stub));
        memset(raw_desc, 0x3C, sizeof(raw_desc));

        RPC_MESSAGE msg_val;
        memset(&msg_val, 0, sizeof(msg_val));
        msg_val.Buffer = payload;
        msg_val.BufferLength = sizeof(payload);
        memcpy(raw_msg + 1, &msg_val, sizeof(msg_val));

        MIDL_STUB_DESC desc_val;
        memset(&desc_val, 0, sizeof(desc_val));
        desc_val.Version = 0x000a000c; /* exact max supported stub version */
        memcpy(raw_desc + 1, &desc_val, sizeof(desc_val));

        pNdrExtStubInitialize(
            (PRPC_MESSAGE)(raw_msg + 1),
            (PMIDL_STUB_MESSAGE)(raw_stub + 1),
            (PMIDL_STUB_DESC)(raw_desc + 1),
            (IRpcChannelBuffer *)&chan);

        CHECK(raw_msg[0] == 0x5A && raw_msg[sizeof(RPC_MESSAGE) + 1] == 0x5A);
        CHECK(raw_stub[0] == 0xA5 && raw_stub[sizeof(MIDL_STUB_MESSAGE) + 1] == 0xA5);
        CHECK(raw_desc[0] == 0x3C && raw_desc[sizeof(MIDL_STUB_DESC) + 1] == 0x3C);

        MIDL_STUB_MESSAGE got_stub;
        memcpy(&got_stub, raw_stub + 1, sizeof(got_stub));
        CHECK(got_stub.RpcMsg == (PRPC_MESSAGE)(raw_msg + 1));
        CHECK(got_stub.Buffer == payload);
        CHECK(got_stub.BufferStart == payload);
        CHECK(got_stub.BufferEnd == payload + sizeof(payload));
        CHECK(got_stub.pRpcChannelBuffer == (IRpcChannelBuffer *)&chan);
        CHECK(got_stub.dwDestContext == MSHCTX_INPROC);
        CHECK(got_stub.pvDestContext == (void *)(ULONG_PTR)0x12345678ULL);
        CHECK(chan.get_dest_ctx_calls == 1);

        /* Version > 0x000a000c raises RPC_X_WRONG_STUB_VERSION (0x725) before GetDestCtx. */
        desc_val.Version = 0x000a000d;
        memcpy(raw_desc + 1, &desc_val, sizeof(desc_val));
        EXPECT_EXC(
            pNdrExtStubInitialize,
            RPC_X_WRONG_STUB_VERSION,
            pNdrExtStubInitialize(
                (PRPC_MESSAGE)(raw_msg + 1),
                (PMIDL_STUB_MESSAGE)(raw_stub + 1),
                (PMIDL_STUB_DESC)(raw_desc + 1),
                (IRpcChannelBuffer *)&chan));
        CHECK(chan.get_dest_ctx_calls == 1);
        memcpy(&got_stub, raw_stub + 1, sizeof(got_stub));
        CHECK(got_stub.pRpcChannelBuffer == (IRpcChannelBuffer *)&chan);
        CHECK(got_stub.dwDestContext == MSHCTX_DIFFERENTMACHINE);

        /* Invalid descriptors / overlap / NULL or forged channel raise RPC_X_BAD_STUB_DATA. */
        desc_val.Version = 0x50002;
        memcpy(raw_desc + 1, &desc_val, sizeof(desc_val));
        EXPECT_EXC(
            pNdrExtStubInitialize,
            RPC_X_BAD_STUB_DATA,
            pNdrExtStubInitialize(NULL, (PMIDL_STUB_MESSAGE)(raw_stub + 1), (PMIDL_STUB_DESC)(raw_desc + 1), (IRpcChannelBuffer *)&chan));
        EXPECT_EXC(
            pNdrExtStubInitialize,
            RPC_X_BAD_STUB_DATA,
            pNdrExtStubInitialize((PRPC_MESSAGE)(raw_msg + 1), NULL, (PMIDL_STUB_DESC)(raw_desc + 1), (IRpcChannelBuffer *)&chan));
        EXPECT_EXC(
            pNdrExtStubInitialize,
            RPC_X_BAD_STUB_DATA,
            pNdrExtStubInitialize((PRPC_MESSAGE)(raw_stub + 1), (PMIDL_STUB_MESSAGE)(raw_stub + 1), (PMIDL_STUB_DESC)(raw_desc + 1), (IRpcChannelBuffer *)&chan));
        EXPECT_EXC(
            pNdrExtStubInitialize,
            RPC_X_BAD_STUB_DATA,
            pNdrExtStubInitialize((PRPC_MESSAGE)(raw_msg + 1), (PMIDL_STUB_MESSAGE)(raw_stub + 1), (PMIDL_STUB_DESC)(raw_desc + 1), NULL));

        BYTE rw_stub_code[16];
        memset(rw_stub_code, 0xC3, sizeof(rw_stub_code));
        void *bad_chan_vtbl[8];
        for (int i = 0; i < 8; ++i) bad_chan_vtbl[i] = rw_stub_code;
        void *forged_chan[1] = { bad_chan_vtbl };
        EXPECT_EXC(
            pNdrExtStubInitialize,
            RPC_X_BAD_STUB_DATA,
            pNdrExtStubInitialize((PRPC_MESSAGE)(raw_msg + 1), (PMIDL_STUB_MESSAGE)(raw_stub + 1), (PMIDL_STUB_DESC)(raw_desc + 1), (IRpcChannelBuffer *)forged_chan));
    }

    /* =======================================================================
     * 3. RoReportCapabilityCheckFailure (#557)
     * ======================================================================= */
    {
        pRoClearError();
        CHECK(pRoSetErrorReportingFlags(RO_ERROR_REPORTING_USESETERRORINFO) == S_OK);

        SID_IDENTIFIER_AUTHORITY app_pkg_auth = { { 0, 0, 0, 0, 0, 15 } };
        PSID alloc_sid = NULL;
        CHECK(pAllocateAndInitializeSid(&app_pkg_auth, 3, 3, 1024, 42, 0, 0, 0, 0, 0, &alloc_sid));
        CHECK(alloc_sid != NULL);

        /* Copy S-1-15-3-1024-42 (20 bytes) into odd-aligned guest buffer with sentinels. */
        BYTE raw_sid[22];
        memset(raw_sid, 0xDD, sizeof(raw_sid));
        memcpy(raw_sid + 1, alloc_sid, 20);
        pFreeSid(alloc_sid);

        /* NULL capabilitySid -> FALSE + ERROR_INVALID_PARAMETER, no REI set. */
        SetLastError(0);
        CHECK(pRoReportCapabilityCheckFailure(E_ACCESSDENIED, 18, L"Capability missing", NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        void *rei = (void *)(ULONG_PTR)0x1;
        CHECK(pGetRestrictedErrorInfo(&rei) == S_FALSE && rei == NULL);

        /* SUCCEEDED HRESULTs -> FALSE, no REI set. */
        CHECK(pRoReportCapabilityCheckFailure(S_OK, 18, L"Capability missing", (PSID)(raw_sid + 1)) == FALSE);
        CHECK(pRoReportCapabilityCheckFailure(S_FALSE, 18, L"Capability missing", (PSID)(raw_sid + 1)) == FALSE);
        CHECK(pGetRestrictedErrorInfo(&rei) == S_FALSE && rei == NULL);

        /* Positive path with odd-aligned truncated UTF-16 message + odd-aligned SID. */
        const WCHAR src_msg[] = L"Capability missing";
        BYTE raw_msg[sizeof(src_msg) + 2];
        memset(raw_msg, 0xEE, sizeof(raw_msg));
        memcpy(raw_msg + 1, src_msg, sizeof(src_msg));

        CHECK(pRoReportCapabilityCheckFailure(
            E_ACCESSDENIED, 10, (LPCWSTR)(raw_msg + 1), (PSID)(raw_sid + 1)) == TRUE);
        CHECK(raw_sid[0] == 0xDD && raw_sid[21] == 0xDD);
        CHECK(raw_msg[0] == 0xEE && raw_msg[sizeof(src_msg) + 1] == 0xEE);

        rei = NULL;
        CHECK(pGetRestrictedErrorInfo(&rei) == S_OK && rei != NULL);
        void **vtbl = *(void ***)rei;
        rei_get_details_fn get_details = (rei_get_details_fn)vtbl[3];
        rei_get_ref_fn get_ref = (rei_get_ref_fn)vtbl[4];
        unk_release_fn release = (unk_release_fn)vtbl[2];

        WCHAR *desc = NULL, *rdesc = NULL, *cap_sid = NULL, *ref_str = NULL;
        HRESULT hr_out = S_OK;
        CHECK(get_details(rei, &desc, &hr_out, &rdesc, &cap_sid) == S_OK);
        CHECK(hr_out == E_ACCESSDENIED);
        CHECK(desc && wcscmp(desc, L"Capability") == 0);
        CHECK(rdesc && wcscmp(rdesc, L"Capability") == 0);
        CHECK(cap_sid && wcscmp(cap_sid, L"S-1-15-3-1024-42") == 0);

        CHECK(get_ref(rei, &ref_str) == S_OK && ref_str && *ref_str);
        void *resolved = NULL;
        CHECK(pRoResolveRestrictedErrorInfoReference(ref_str, &resolved) == S_OK && resolved == rei);

        pSysFreeString(desc);
        pSysFreeString(rdesc);
        pSysFreeString(cap_sid);
        pSysFreeString(ref_str);
        CHECK(release(resolved) == 1);
        CHECK(release(rei) == 0);

        /* NULL message falls back to formatted HRESULT while preserving capabilitySid. */
        CHECK(pRoReportCapabilityCheckFailure(E_ACCESSDENIED, 0, NULL, (PSID)(raw_sid + 1)) == TRUE);
        rei = NULL;
        CHECK(pGetRestrictedErrorInfo(&rei) == S_OK && rei != NULL);
        vtbl = *(void ***)rei;
        get_details = (rei_get_details_fn)vtbl[3];
        release = (unk_release_fn)vtbl[2];
        desc = rdesc = cap_sid = NULL;
        hr_out = S_OK;
        CHECK(get_details(rei, &desc, &hr_out, &rdesc, &cap_sid) == S_OK);
        CHECK(hr_out == E_ACCESSDENIED);
        CHECK(desc && wcscmp(desc, L"Error 0x80070005") == 0);
        CHECK(rdesc == NULL);
        CHECK(cap_sid && wcscmp(cap_sid, L"S-1-15-3-1024-42") == 0);
        pSysFreeString(desc);
        pSysFreeString(cap_sid);
        CHECK(release(rei) == 0);

        /* Readable malformed SID skips SetRestrictedErrorInfo and sets ERROR_INVALID_SID. */
        BYTE bad_sid[8] = { 2, 0, 0, 0, 0, 0, 0, 15 };
        SetLastError(0);
        CHECK(pRoReportCapabilityCheckFailure(E_ACCESSDENIED, 0, L"bad", (PSID)bad_sid) == TRUE);
        CHECK(GetLastError() == ERROR_INVALID_SID);
        CHECK(pGetRestrictedErrorInfo(&rei) == S_FALSE && rei == NULL);

        /* RO_ERROR_REPORTING_SUPPRESSSETERRORINFO skips setting thread error info. */
        CHECK(pRoSetErrorReportingFlags(RO_ERROR_REPORTING_SUPPRESSSETERRORINFO) == S_OK);
        CHECK(pRoReportCapabilityCheckFailure(E_ACCESSDENIED, 0, L"suppressed", (PSID)(raw_sid + 1)) == TRUE);
        CHECK(pGetRestrictedErrorInfo(&rei) == S_FALSE && rei == NULL);
        CHECK(pRoSetErrorReportingFlags(RO_ERROR_REPORTING_USESETERRORINFO) == S_OK);
    }

    RemoveVectoredExceptionHandler(veh);
    puts("PASS zero_com52");
    return 0;
}
