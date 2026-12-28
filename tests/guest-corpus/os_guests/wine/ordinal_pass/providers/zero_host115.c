// Dynamic Win64 guest test for retail x64 mfplat.dll host-name resolution and
// loopback socket exports:
//   MFBeginGetHostByName, MFEndGetHostByName,
//   MFCreateSocket, MFCreateSocketListener, MFCreateUdpSockets.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PfnMFShutdown)(void);
typedef HRESULT (WINAPI *PfnMFCreateAsyncResult)(void *, void *, void *, void **);
typedef HRESULT (WINAPI *PfnMFBeginGetHostByName)(LPCWSTR, void *, void *);
typedef HRESULT (WINAPI *PfnMFEndGetHostByName)(void *, void **, DWORD *);
typedef HRESULT (WINAPI *PfnMFCreateSocket)(int, const void *, DWORD, void **);
typedef HRESULT (WINAPI *PfnMFCreateSocketListener)(int, const void *, void **);
typedef HRESULT (WINAPI *PfnMFCreateUdpSockets)(
    const void *, DWORD, void *, const DWORD *, void **, DWORD, void *, void *, void **);
typedef int (WINAPI *PfnCloseSocket)(uintptr_t);

#define HR_OK                         ((HRESULT)0x00000000L)
#define HR_NOINTERFACE                ((HRESULT)0x80004002L)
#define HR_POINTER                    ((HRESULT)0x80004003L)
#define HR_HANDLE                     ((HRESULT)0x80070006L)
#define HR_NOT_SUPPORTED              ((HRESULT)0x80070032L)
#define HR_INVALIDARG                 ((HRESULT)0x80070057L)
#define HR_INSUFFICIENT_BUFFER        ((HRESULT)0x8007007AL)
#define HR_WSA_OPERATION_ABORTED      ((HRESULT)0x800703E3L)
#define HR_WSAEACCES                  ((HRESULT)0x8007271DL)
#define HR_WSAEINVAL                  ((HRESULT)0x80072726L)
#define HR_WSAHOST_NOT_FOUND          ((HRESULT)0x80072AF9L)
#define HR_MF_NET_NAT_FAILED          ((HRESULT)0xC00D2EF9L)
#define HR_MF_PLATFORM_NOT_INIT       ((HRESULT)0xC00D36B0L)
#define HR_MF_INVALIDREQUEST          ((HRESULT)0xC00D36B2L)
#define HR_MF_NET_UDP_BLOCKED         ((HRESULT)0xC00D4268L)
#define HR_MF_NET_EOF                 ((HRESULT)0xC00D426AL)

#define MF_VERSION_VAL                0x00020070u
#define MFSTARTUP_FULL_VAL            0u
#define MFASYNC_QUEUE_MT              5u
#define LOCAL_AF_INET                 2u
#define LOCAL_AF_INET6                23u
#define LOCAL_IPPROTO_TCP             6
#define LOCAL_IPPROTO_UDP             17
#define SOCKADDR_STORAGE_LEN          128u

static const GUID kIID_IUnknown = {
    0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIID_IMFAsyncCallback = {
    0xa27003cf, 0x2354, 0x4f2a, { 0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e }
};
static const GUID kIID_IMFNetChannel = {
    0xa990f0fa, 0x60bb, 0x454b, { 0xa3, 0xbc, 0xb4, 0xfb, 0x11, 0x05, 0x46, 0x97 }
};
static const GUID kIID_Bogus = {
    0x11111111, 0x2222, 0x3333, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55 }
};

typedef struct MFAsyncResultVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetState)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *GetStatus)(void *);
    HRESULT (STDMETHODCALLTYPE *SetStatus)(void *, HRESULT);
    HRESULT (STDMETHODCALLTYPE *GetObject)(void *, void **);
    void   *(STDMETHODCALLTYPE *GetStateNoAddRef)(void *);
} MFAsyncResultVtbl;
typedef struct { const MFAsyncResultVtbl *lpVtbl; } MFAsyncResultObj;

typedef struct ISocketVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *BeginSend)(void *, const BYTE *, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndSend)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *BeginMultipleSend)(void *, const void *, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndMultipleSend)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *BeginReceive)(void *, BYTE *, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndReceive)(void *, void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
    HRESULT (STDMETHODCALLTYPE *GetOptions)(void *, DWORD, BYTE *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *SetOptions)(void *, DWORD, const BYTE *, DWORD);
    HRESULT (STDMETHODCALLTYPE *BeginConnect)(void *, const void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndConnect)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *Join)(void *, const void *, const void *);
    HRESULT (STDMETHODCALLTYPE *Leave)(void *, const void *);
    HRESULT (STDMETHODCALLTYPE *BeginMultipleSendTo)(
        void *, const void *, DWORD, const void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndMultipleSendTo)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *BeginReceiveFrom)(
        void *, BYTE *, DWORD, void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndReceiveFrom)(void *, void *, DWORD *);
    uintptr_t (STDMETHODCALLTYPE *GetSocket)(void *);
} ISocketVtbl;
typedef struct { const ISocketVtbl *lpVtbl; } ISocketObj;

typedef struct ISocketListenerVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Listen)(void *, DWORD);
    HRESULT (STDMETHODCALLTYPE *BeginAccept)(void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndAccept)(void *, void *, void **);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
    HRESULT (STDMETHODCALLTYPE *GetOptions)(void *, DWORD, BYTE *, DWORD *);
} ISocketListenerVtbl;
typedef struct { const ISocketListenerVtbl *lpVtbl; } ISocketListenerObj;

typedef struct GuestAsyncCbVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} GuestAsyncCbVtbl;

static PfnMFEndGetHostByName g_end_host = NULL;

typedef struct GuestAsyncCb {
    const GuestAsyncCbVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE done_event;
    volatile LONG invoked;
    DWORD worker_tid;
    void *result;
    int reenter_end_host;
    HRESULT reenter_hr;
    DWORD reenter_count;
} GuestAsyncCb;

static HRESULT STDMETHODCALLTYPE cb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IMFAsyncCallback, sizeof(GUID)) == 0) {
        GuestAsyncCb *c = (GuestAsyncCb *)self;
        InterlockedIncrement(&c->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE cb_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestAsyncCb *)self)->refs);
}

static ULONG STDMETHODCALLTYPE cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestAsyncCb *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    if (flags) *flags = 0;
    if (queue) *queue = MFASYNC_QUEUE_MT;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cb_invoke(void *self, void *pAsyncResult) {
    GuestAsyncCb *c = (GuestAsyncCb *)self;
    c->worker_tid = GetCurrentThreadId();
    if (c->reenter_end_host && g_end_host) {
        void *addrs = NULL;
        DWORD cnt = 0;
        c->reenter_hr = g_end_host(pAsyncResult, &addrs, &cnt);
        c->reenter_count = cnt;
    }
    if (pAsyncResult) {
        ((MFAsyncResultObj *)pAsyncResult)->lpVtbl->AddRef(pAsyncResult);
    }
    c->result = pAsyncResult;
    InterlockedIncrement(&c->invoked);
    SetEvent(c->done_event);
    return HR_OK;
}

static const GuestAsyncCbVtbl g_cb_vtbl = {
    cb_qi,
    cb_addref,
    cb_release,
    cb_get_params,
    cb_invoke,
};

static void init_cb(GuestAsyncCb *c, int reenter) {
    memset(c, 0, sizeof(*c));
    c->lpVtbl = &g_cb_vtbl;
    c->refs = 1;
    c->done_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    c->reenter_end_host = reenter;
}

static void free_cb(GuestAsyncCb *c) {
    if (c->result) {
        ((MFAsyncResultObj *)c->result)->lpVtbl->Release(c->result);
        c->result = NULL;
    }
    if (c->done_event) {
        CloseHandle(c->done_event);
        c->done_event = NULL;
    }
}

// Guest INATManager mock for MFCreateUdpSockets (3-slot vtable: IsEnabled, CreateMapping, DeleteMapping).
typedef struct GuestNatVtbl {
    BOOL    (STDMETHODCALLTYPE *IsEnabled)(void *);
    HRESULT (STDMETHODCALLTYPE *CreateMapping)(void *, const void *, DWORD, DWORD, void *, void **);
    HRESULT (STDMETHODCALLTYPE *DeleteMapping)(void *, void *);
} GuestNatVtbl;

typedef struct GuestNatMgr {
    const GuestNatVtbl *lpVtbl;
    BOOL enabled;
    int fail_on_call;
    int create_calls;
    int delete_calls;
} GuestNatMgr;

static BOOL STDMETHODCALLTYPE nat_is_enabled(void *self) {
    return ((GuestNatMgr *)self)->enabled;
}

static HRESULT STDMETHODCALLTYPE nat_create_mapping(
    void *self, const void *local_addr, DWORD r8, DWORD r9, void *ext_addr, void **cookie)
{
    (void)r8;
    (void)r9;
    GuestNatMgr *n = (GuestNatMgr *)self;
    n->create_calls++;
    if (n->fail_on_call > 0 && n->create_calls >= n->fail_on_call) {
        return (HRESULT)0x80004005L;
    }
    if (ext_addr && local_addr) {
        memcpy(ext_addr, local_addr, SOCKADDR_STORAGE_LEN);
    }
    if (cookie) {
        *cookie = (void *)(uintptr_t)(0x1000u + (unsigned)n->create_calls);
    }
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE nat_delete_mapping(void *self, void *cookie) {
    (void)cookie;
    GuestNatMgr *n = (GuestNatMgr *)self;
    n->delete_calls++;
    return HR_OK;
}

static const GuestNatVtbl g_nat_vtbl = {
    nat_is_enabled,
    nat_create_mapping,
    nat_delete_mapping,
};

static WORD get_u16(const BYTE *p) { WORD v = 0; memcpy(&v, p, 2); return v; }
static DWORD get_u32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, 4); return v; }
static void *get_ptr(const BYTE *p) { void *v = NULL; memcpy(&v, p, sizeof(v)); return v; }
static void put_u16(BYTE *p, WORD v) { memcpy(p, &v, 2); }
static void put_u32(BYTE *p, DWORD v) { memcpy(p, &v, 4); }
static void put_ptr(BYTE *p, const void *v) { memcpy(p, &v, sizeof(v)); }

static WORD get_be16(const BYTE *p) {
    return (WORD)(((WORD)p[0] << 8) | (WORD)p[1]);
}

static void fill_v4_storage(BYTE *sa, BYTE a, BYTE b, BYTE c, BYTE d, WORD port_host) {
    memset(sa, 0, SOCKADDR_STORAGE_LEN);
    put_u16(sa + 0, (WORD)LOCAL_AF_INET);
    sa[2] = (BYTE)(port_host >> 8);
    sa[3] = (BYTE)(port_host & 0xFFu);
    sa[4] = a;
    sa[5] = b;
    sa[6] = c;
    sa[7] = d;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mf  = LoadLibraryW(L"mfplat.dll");
    CHECK(k32 != NULL && mf != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(mf));

    PfnMFStartup pMFStartup = (PfnMFStartup)(void *)GetProcAddress(mf, "MFStartup");
    PfnMFShutdown pMFShutdown = (PfnMFShutdown)(void *)GetProcAddress(mf, "MFShutdown");
    PfnMFCreateAsyncResult pCreateAR =
        (PfnMFCreateAsyncResult)(void *)GetProcAddress(mf, "MFCreateAsyncResult");
    PfnMFBeginGetHostByName pBeginHost =
        (PfnMFBeginGetHostByName)(void *)GetProcAddress(mf, "MFBeginGetHostByName");
    PfnMFEndGetHostByName pEndHost =
        (PfnMFEndGetHostByName)(void *)GetProcAddress(mf, "MFEndGetHostByName");
    PfnMFCreateSocket pCreateSocket =
        (PfnMFCreateSocket)(void *)GetProcAddress(mf, "MFCreateSocket");
    PfnMFCreateSocketListener pCreateListener =
        (PfnMFCreateSocketListener)(void *)GetProcAddress(mf, "MFCreateSocketListener");
    PfnMFCreateUdpSockets pCreateUdp =
        (PfnMFCreateUdpSockets)(void *)GetProcAddress(mf, "MFCreateUdpSockets");

    CHECK(pMFStartup && pMFShutdown && pCreateAR);
    CHECK(pBeginHost && pEndHost && pCreateSocket && pCreateListener && pCreateUdp);
    g_end_host = pEndHost;

    // 1. Pre-MFStartup gating across all 5 exports.
    {
        BYTE sa[SOCKADDR_STORAGE_LEN];
        void *out_p = NULL;
        DWORD out_c = 0;
        DWORD flags[2] = { 0, 0 };
        fill_v4_storage(sa, 127, 0, 0, 1, 0);
        CHECK(pBeginHost(L"localhost", NULL, NULL) == HR_MF_PLATFORM_NOT_INIT);
        CHECK(pEndHost(NULL, &out_p, &out_c) == HR_MF_PLATFORM_NOT_INIT);
        CHECK(pCreateSocket(LOCAL_IPPROTO_TCP, sa, 0, &out_p) == HR_MF_PLATFORM_NOT_INIT);
        CHECK(pCreateListener(0, sa, &out_p) == HR_MF_PLATFORM_NOT_INIT);
        CHECK(pCreateUdp(NULL, 0, sa, flags, &out_p, 1, NULL, NULL, NULL) == HR_MF_PLATFORM_NOT_INIT);
    }

    CHECK(pMFStartup(MF_VERSION_VAL, 1u /* MFSTARTUP_NOSOCKET */) == HR_OK);
    CHECK(pBeginHost(L"localhost", NULL, NULL) == HR_MF_PLATFORM_NOT_INIT);
    CHECK(pMFShutdown() == HR_OK);
    CHECK(pMFStartup(MF_VERSION_VAL, MFSTARTUP_FULL_VAL) == HR_OK);
    DWORD main_tid = GetCurrentThreadId();

    // 2. MFBeginGetHostByName / MFEndGetHostByName: validation, identity, reentry, unaligned spans.
    {
        uintptr_t fake_vtbl[5] = { 0x1000, 0x1000, 0x1000, 0x1000, 0x1000 };
        void *fake_cb = (void *)&fake_vtbl;
        CHECK(pBeginHost(L"localhost", NULL, NULL) == HR_INVALIDARG);
        CHECK(pBeginHost(L"localhost", &fake_cb, NULL) == HR_POINTER);

        GuestAsyncCb cb_f;
        init_cb(&cb_f, 0);
        CHECK(cb_f.done_event != NULL);
        void *foreign_ar = NULL;
        CHECK(pCreateAR(NULL, &cb_f, NULL, &foreign_ar) == HR_OK && foreign_ar != NULL);
        void *a_out = NULL;
        DWORD c_out = 0;
        CHECK(pEndHost(foreign_ar, &a_out, &c_out) == HR_INVALIDARG);
        ((MFAsyncResultObj *)foreign_ar)->lpVtbl->Release(foreign_ar);
        free_cb(&cb_f);

        // "localhost" async resolution with reentrant MFEndGetHostByName inside Invoke.
        GuestAsyncCb cb_lo;
        init_cb(&cb_lo, 1);
        CHECK(cb_lo.done_event != NULL);
        CHECK(pBeginHost(L"localhost", &cb_lo, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb_lo.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(cb_lo.invoked == 1);
        CHECK(cb_lo.worker_tid != main_tid);
        CHECK(cb_lo.reenter_hr == HR_OK && cb_lo.reenter_count == 2u);

        // Repeat MFEndGetHostByName onto unaligned out-pointers while pResult is alive.
        BYTE raw_out[32];
        memset(raw_out, 0, sizeof(raw_out));
        CHECK(pEndHost(cb_lo.result, (void **)(raw_out + 1), (DWORD *)(raw_out + 13)) == HR_OK);
        const BYTE *addrs = (const BYTE *)get_ptr(raw_out + 1);
        DWORD cnt = get_u32(raw_out + 13);
        CHECK(addrs != NULL && cnt == 2u);
        CHECK(get_u16(addrs) == LOCAL_AF_INET);
        CHECK(addrs[4] == 127 && addrs[5] == 0 && addrs[6] == 0 && addrs[7] == 1);
        const BYTE *second = addrs + SOCKADDR_STORAGE_LEN;
        CHECK(get_u16(second) == LOCAL_AF_INET6 && second[23] == 1);
        free_cb(&cb_lo);

        // NULL name (local computer name) and numeric literal.
        GuestAsyncCb cb_null;
        init_cb(&cb_null, 0);
        CHECK(pBeginHost(NULL, &cb_null, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb_null.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(pEndHost(cb_null.result, &a_out, &c_out) == HR_OK && c_out == 2u);
        free_cb(&cb_null);

        GuestAsyncCb cb_v6;
        init_cb(&cb_v6, 0);
        CHECK(pBeginHost(L"[::1]", &cb_v6, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb_v6.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(pEndHost(cb_v6.result, &a_out, &c_out) == HR_OK && c_out == 1u);
        CHECK(get_u16((const BYTE *)a_out) == LOCAL_AF_INET6 && ((const BYTE *)a_out)[23] == 1);
        free_cb(&cb_v6);

        // External non-local hostname must fail locally with WSAHOST_NOT_FOUND.
        GuestAsyncCb cb_ext;
        init_cb(&cb_ext, 0);
        CHECK(pBeginHost(L"external.example.invalid", &cb_ext, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb_ext.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(pEndHost(cb_ext.result, &a_out, &c_out) == HR_WSAHOST_NOT_FOUND);
        free_cb(&cb_ext);
    }

    // 3. MFCreateSocketListener + MFCreateSocket (TCP loopback roundtrip, options, EOF, abort).
    {
        BYTE any_sa[SOCKADDR_STORAGE_LEN];
        BYTE ext_sa[SOCKADDR_STORAGE_LEN];
        BYTE unaligned_lo[SOCKADDR_STORAGE_LEN + 4];
        fill_v4_storage(any_sa, 0, 0, 0, 0, 0);
        fill_v4_storage(ext_sa, 8, 8, 8, 8, 80);
        fill_v4_storage(unaligned_lo + 1, 127, 0, 0, 1, 0);

        void *bad = NULL;
        CHECK(pCreateSocket(LOCAL_IPPROTO_TCP, any_sa, 0, &bad) == HR_WSAEACCES && bad == NULL);
        CHECK(pCreateListener(0, any_sa, &bad) == HR_WSAEACCES && bad == NULL);

        void *raw_listener = NULL;
        CHECK(pCreateListener(0, unaligned_lo + 1, &raw_listener) == HR_OK && raw_listener != NULL);
        ISocketListenerObj *listener = (ISocketListenerObj *)raw_listener;

        void *qi_out = (void *)1;
        CHECK(listener->lpVtbl->QueryInterface(listener, &kIID_IUnknown, &qi_out) == HR_NOINTERFACE);
        CHECK(qi_out == NULL);

        // Listener GetOptions checks (short buffer, unsupported option, unaligned output).
        BYTE bound_buf[SOCKADDR_STORAGE_LEN + 4];
        DWORD opt_len = 8u;
        CHECK(listener->lpVtbl->GetOptions(listener, 0, bound_buf + 1, &opt_len) == HR_INSUFFICIENT_BUFFER);
        CHECK(opt_len == SOCKADDR_STORAGE_LEN);
        CHECK(listener->lpVtbl->GetOptions(listener, 99, bound_buf + 1, &opt_len) == HR_NOT_SUPPORTED);
        CHECK(opt_len == 0u);
        opt_len = SOCKADDR_STORAGE_LEN;
        CHECK(listener->lpVtbl->GetOptions(listener, 0, bound_buf + 1, &opt_len) == HR_OK);
        CHECK(opt_len == SOCKADDR_STORAGE_LEN);
        WORD listen_port = get_be16(bound_buf + 1 + 2);
        CHECK(listen_port != 0);

        CHECK(listener->lpVtbl->Listen(listener, 4) == HR_OK);

        GuestAsyncCb cb_acc;
        init_cb(&cb_acc, 0);
        CHECK(listener->lpVtbl->BeginAccept(listener, &cb_acc, NULL) == HR_OK);

        void *raw_client = NULL;
        CHECK(pCreateSocket(LOCAL_IPPROTO_TCP, unaligned_lo + 1, 0, &raw_client) == HR_OK && raw_client != NULL);
        ISocketObj *client = (ISocketObj *)raw_client;

        // ISocket QI + GetSocket + GetOptions/SetOptions + non-loopback connect rejection.
        void *ch = NULL;
        CHECK(client->lpVtbl->QueryInterface(client, &kIID_IMFNetChannel, &ch) == HR_OK && ch == client);
        client->lpVtbl->Release(ch);
        CHECK(client->lpVtbl->QueryInterface(client, &kIID_Bogus, &ch) == HR_NOINTERFACE && ch == NULL);
        CHECK(client->lpVtbl->GetSocket(client) != (uintptr_t)-1);

        DWORD is_tcp = 0, sz4 = 4;
        CHECK(client->lpVtbl->GetOptions(client, 0, (BYTE *)&is_tcp, &sz4) == HR_OK && is_tcp == 1u);
        DWORD nodelay = 1;
        CHECK(client->lpVtbl->SetOptions(client, 0x35, (const BYTE *)&nodelay, 4) == HR_OK);

        GuestAsyncCb cb_badconn;
        init_cb(&cb_badconn, 0);
        CHECK(client->lpVtbl->BeginConnect(client, ext_sa, &cb_badconn, NULL) == HR_WSAEACCES);
        free_cb(&cb_badconn);

        GuestAsyncCb cb_conn;
        init_cb(&cb_conn, 0);
        CHECK(client->lpVtbl->BeginConnect(client, bound_buf + 1, &cb_conn, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb_conn.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(cb_acc.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(client->lpVtbl->EndConnect(client, cb_conn.result) == HR_OK);

        void *raw_server = NULL;
        CHECK(listener->lpVtbl->EndAccept(listener, cb_acc.result, &raw_server) == HR_OK && raw_server != NULL);
        ISocketObj *server = (ISocketObj *)raw_server;

        // Unaligned scatter BeginMultipleSend -> unaligned BeginReceive.
        GuestAsyncCb cb_recv, cb_send;
        init_cb(&cb_recv, 0);
        init_cb(&cb_send, 0);
        BYTE rbuf[40];
        memset(rbuf, 0, sizeof(rbuf));
        CHECK(server->lpVtbl->BeginReceive(server, rbuf + 1, 32, &cb_recv, NULL) == HR_OK);

        const char *seg1 = "mf-tcp-";
        const char *seg2 = "host115";
        BYTE iov_raw[36];
        memset(iov_raw, 0, sizeof(iov_raw));
        put_ptr(iov_raw + 1 + 0, seg1);
        put_u32(iov_raw + 1 + 8, 7u);
        put_ptr(iov_raw + 1 + 16, seg2);
        put_u32(iov_raw + 1 + 24, 7u);
        CHECK(client->lpVtbl->BeginMultipleSend(client, iov_raw + 1, 2, &cb_send, NULL) == HR_OK);

        CHECK(WaitForSingleObject(cb_send.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(cb_recv.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(server->lpVtbl->EndMultipleSend(server, cb_send.result) == HR_INVALIDARG);
        CHECK(client->lpVtbl->EndMultipleSend(client, cb_send.result) == HR_OK);

        BYTE got_raw[8];
        memset(got_raw, 0, sizeof(got_raw));
        CHECK(server->lpVtbl->EndReceive(server, cb_recv.result, (DWORD *)(got_raw + 1)) == HR_OK);
        CHECK(get_u32(got_raw + 1) == 14u);
        CHECK(memcmp(rbuf + 1, "mf-tcp-host115", 14) == 0);

        // Close client -> server receives clean EOF (MF_E_NET_EOF).
        CHECK(client->lpVtbl->Close(client) == HR_OK);
        GuestAsyncCb cb_eof;
        init_cb(&cb_eof, 0);
        CHECK(server->lpVtbl->BeginReceive(server, rbuf + 1, 16, &cb_eof, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb_eof.done_event, 3000) == WAIT_OBJECT_0);
        DWORD eof_bytes = 99u;
        CHECK(server->lpVtbl->EndReceive(server, cb_eof.result, &eof_bytes) == HR_MF_NET_EOF);
        free_cb(&cb_eof);

        // Closing listener aborts pending BeginAccept cleanly.
        GuestAsyncCb cb_abort;
        init_cb(&cb_abort, 0);
        CHECK(listener->lpVtbl->BeginAccept(listener, &cb_abort, NULL) == HR_OK);
        CHECK(listener->lpVtbl->Close(listener) == HR_OK);
        CHECK(WaitForSingleObject(cb_abort.done_event, 3000) == WAIT_OBJECT_0);
        void *aborted = (void *)1;
        CHECK(listener->lpVtbl->EndAccept(listener, cb_abort.result, &aborted) == HR_HANDLE);
        CHECK(aborted == NULL);
        free_cb(&cb_abort);

        server->lpVtbl->Close(server);
        server->lpVtbl->Release(server);
        client->lpVtbl->Release(client);
        listener->lpVtbl->Release(listener);
        free_cb(&cb_acc);
        free_cb(&cb_conn);
        free_cb(&cb_recv);
        free_cb(&cb_send);
    }

    // 4. MFCreateUdpSockets: even/odd pair, datagram roundtrip, multicast Join/Leave, NAT callbacks.
    {
        BYTE local_sa[SOCKADDR_STORAGE_LEN + 4];
        BYTE ext_sa[SOCKADDR_STORAGE_LEN];
        fill_v4_storage(local_sa + 1, 127, 0, 0, 1, 0);
        fill_v4_storage(ext_sa, 8, 8, 8, 8, 53);
        DWORD flags[2] = { 0, 0 };
        BYTE socks_raw[20];
        memset(socks_raw, 0, sizeof(socks_raw));

        CHECK(pCreateUdp(NULL, 0, local_sa + 1, flags, (void **)(socks_raw + 1), 0, NULL, NULL, NULL) == HR_INVALIDARG);
        CHECK(pCreateUdp(NULL, 0, local_sa + 1, flags, (void **)(socks_raw + 1), 3, NULL, NULL, NULL) == HR_INVALIDARG);
        CHECK(pCreateUdp(NULL, 0, ext_sa, flags, (void **)(socks_raw + 1), 1, NULL, NULL, NULL) == HR_WSAEACCES);

        CHECK(pCreateUdp(NULL, 0, local_sa + 1, flags, (void **)(socks_raw + 1), 2, NULL, NULL, NULL) == HR_OK);
        ISocketObj *s0 = (ISocketObj *)get_ptr(socks_raw + 1);
        ISocketObj *s1 = (ISocketObj *)get_ptr(socks_raw + 1 + sizeof(void *));
        CHECK(s0 != NULL && s1 != NULL);

        BYTE a0[SOCKADDR_STORAGE_LEN], a1[SOCKADDR_STORAGE_LEN];
        DWORD l0 = SOCKADDR_STORAGE_LEN, l1 = SOCKADDR_STORAGE_LEN;
        CHECK(s0->lpVtbl->GetOptions(s0, 0x65, a0, &l0) == HR_OK);
        CHECK(s1->lpVtbl->GetOptions(s1, 0x65, a1, &l1) == HR_OK);
        WORD p0 = get_be16(a0 + 2);
        WORD p1 = get_be16(a1 + 2);
        CHECK((p0 & 1u) == 0u && p1 == (WORD)(p0 + 1u));

        // UDP BeginMultipleSendTo -> BeginReceiveFrom + non-loopback rejection.
        GuestAsyncCb cb_ur, cb_us;
        init_cb(&cb_ur, 0);
        init_cb(&cb_us, 0);
        BYTE rbuf[32];
        BYTE from_raw[SOCKADDR_STORAGE_LEN + 4];
        memset(rbuf, 0, sizeof(rbuf));
        memset(from_raw, 0, sizeof(from_raw));
        CHECK(s1->lpVtbl->BeginReceiveFrom(s1, rbuf, sizeof(rbuf), from_raw + 1, &cb_ur, NULL) == HR_OK);

        const char *u1 = "rtp+";
        const char *u2 = "rtcp";
        BYTE iovs[32];
        memset(iovs, 0, sizeof(iovs));
        put_ptr(iovs + 0, u1);
        put_u32(iovs + 8, 4u);
        put_ptr(iovs + 16, u2);
        put_u32(iovs + 24, 4u);
        CHECK(s0->lpVtbl->BeginMultipleSendTo(s0, iovs, 2, ext_sa, &cb_us, NULL) == HR_WSAEACCES);
        CHECK(s0->lpVtbl->BeginMultipleSendTo(s0, iovs, 2, a1, &cb_us, NULL) == HR_OK);

        CHECK(WaitForSingleObject(cb_us.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(cb_ur.done_event, 3000) == WAIT_OBJECT_0);
        CHECK(s0->lpVtbl->EndMultipleSendTo(s0, cb_us.result) == HR_OK);
        DWORD ugot = 0;
        CHECK(s1->lpVtbl->EndReceiveFrom(s1, cb_ur.result, &ugot) == HR_OK && ugot == 8u);
        CHECK(memcmp(rbuf, "rtp+rtcp", 8) == 0);
        CHECK(get_be16(from_raw + 1 + 2) == p0);
        free_cb(&cb_ur);
        free_cb(&cb_us);

        // Loopback multicast Join/Leave + non-multicast rejection.
        BYTE mcast[SOCKADDR_STORAGE_LEN];
        fill_v4_storage(mcast, 239, 255, 1, 115, p0);
        CHECK(s0->lpVtbl->Join(s0, a0, NULL) == HR_WSAEINVAL);
        CHECK(s0->lpVtbl->Join(s0, mcast, NULL) == HR_OK);
        CHECK(s0->lpVtbl->Leave(s0, mcast) == HR_OK);

        s0->lpVtbl->Close(s0);
        s1->lpVtbl->Close(s1);
        s0->lpVtbl->Release(s0);
        s1->lpVtbl->Release(s1);

        // Explicit port range + validated NAT manager success and rollback paths.
        DWORD range[2] = { 49200u, 49240u };
        BYTE ext_out[SOCKADDR_STORAGE_LEN * 2];
        void *cookies[2] = { NULL, NULL };
        void *nat_socks[2] = { NULL, NULL };
        GuestNatMgr nat = { &g_nat_vtbl, TRUE, 0, 0, 0 };
        fill_v4_storage(local_sa + 1, 127, 0, 0, 1, 0);
        CHECK(pCreateUdp(range, 1, local_sa + 1, flags, nat_socks, 2, &nat, ext_out, cookies) == HR_OK);
        CHECK(nat.create_calls == 2 && nat.delete_calls == 0);
        CHECK(cookies[0] != NULL && cookies[1] != NULL);
        CHECK(nat_socks[0] != NULL && nat_socks[1] != NULL);
        ((ISocketObj *)nat_socks[0])->lpVtbl->Close(nat_socks[0]);
        ((ISocketObj *)nat_socks[1])->lpVtbl->Close(nat_socks[1]);
        ((ISocketObj *)nat_socks[0])->lpVtbl->Release(nat_socks[0]);
        ((ISocketObj *)nat_socks[1])->lpVtbl->Release(nat_socks[1]);

        GuestNatMgr nat_fail = { &g_nat_vtbl, TRUE, 2, 0, 0 };
        cookies[0] = cookies[1] = NULL;
        nat_socks[0] = nat_socks[1] = NULL;
        fill_v4_storage(local_sa + 1, 127, 0, 0, 1, 0);
        CHECK(pCreateUdp(range, 1, local_sa + 1, flags, nat_socks, 2, &nat_fail, ext_out, cookies) == HR_MF_NET_NAT_FAILED);
        CHECK(nat_fail.create_calls == 2 && nat_fail.delete_calls == 1);
        CHECK(cookies[0] == NULL && cookies[1] == NULL);
        CHECK(nat_socks[0] == NULL && nat_socks[1] == NULL);
    }

    // 5. Hardening regressions: forged COM, cross-kind End*, guest closesocket,
    //    blocking-mode Close() abort, and explicit UDP port-range bounds.
    {
        HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
        CHECK(ws2 != NULL);
        PfnCloseSocket pCloseSocket = (PfnCloseSocket)(void *)GetProcAddress(ws2, "closesocket");
        CHECK(pCloseSocket != NULL);

        BYTE lo_sa[SOCKADDR_STORAGE_LEN];
        fill_v4_storage(lo_sa, 127, 0, 0, 1, 0);

        void *raw_s = NULL;
        CHECK(pCreateSocket(LOCAL_IPPROTO_UDP, lo_sa, 0, &raw_s) == HR_OK && raw_s != NULL);
        ISocketObj *s = (ISocketObj *)raw_s;

        // Forged stack ISocket sharing genuine vtable must be rejected safely.
        struct { const ISocketVtbl *lpVtbl; DWORD refs; DWORD pad; uintptr_t bogus; } forged_s;
        forged_s.lpVtbl = s->lpVtbl;
        forged_s.refs = 1;
        forged_s.pad = 0;
        forged_s.bogus = (uintptr_t)0x41414141u;
        CHECK(forged_s.lpVtbl->AddRef(&forged_s) == 0u);
        CHECK(forged_s.lpVtbl->Release(&forged_s) == 0u);
        CHECK(forged_s.lpVtbl->Close(&forged_s) == HR_INVALIDARG);
        CHECK(forged_s.lpVtbl->GetSocket(&forged_s) == (uintptr_t)-1);

        // Passing native ISocket as IMFAsyncCallback must be rejected.
        CHECK(pBeginHost(L"localhost", s, NULL) == HR_INVALIDARG);

        // Blocking-mode SetOptions(0x32, &1, 4) + pending BeginReceive aborts on Close(),
        // cross-kind EndReceiveFrom fails with HR_INVALIDARG, and double EndReceive fails.
        DWORD blocking_on = 1u;
        CHECK(s->lpVtbl->SetOptions(s, 0x32, (const BYTE *)&blocking_on, 4) == HR_OK);
        GuestAsyncCb cb_blk;
        init_cb(&cb_blk, 0);
        BYTE rbuf[16];
        memset(rbuf, 0, sizeof(rbuf));
        CHECK(s->lpVtbl->BeginReceive(s, rbuf, sizeof(rbuf), &cb_blk, NULL) == HR_OK);
        CHECK(s->lpVtbl->Close(s) == HR_OK);
        CHECK(WaitForSingleObject(cb_blk.done_event, 3000) == WAIT_OBJECT_0);
        DWORD got = 0u;
        CHECK(s->lpVtbl->EndReceiveFrom(s, cb_blk.result, &got) == HR_INVALIDARG);
        CHECK(s->lpVtbl->EndReceive(s, cb_blk.result, &got) == HR_WSA_OPERATION_ABORTED);
        CHECK(s->lpVtbl->EndReceive(s, cb_blk.result, &got) == HR_MF_INVALIDREQUEST);
        free_cb(&cb_blk);
        s->lpVtbl->Release(s);

        // Guest directly calling ws2_32::closesocket(GetSocket()) invalidates ISocket cleanly.
        void *raw_gc = NULL;
        CHECK(pCreateSocket(LOCAL_IPPROTO_TCP, lo_sa, 0, &raw_gc) == HR_OK && raw_gc != NULL);
        ISocketObj *gc = (ISocketObj *)raw_gc;
        uintptr_t raw_h = gc->lpVtbl->GetSocket(gc);
        CHECK(raw_h != (uintptr_t)-1);
        CHECK(pCloseSocket(raw_h) == 0);
        CHECK(gc->lpVtbl->GetSocket(gc) == (uintptr_t)-1);
        DWORD opt_val = 0u, opt_len = 4u;
        CHECK(gc->lpVtbl->GetOptions(gc, 0, (BYTE *)&opt_val, &opt_len) == HR_HANDLE);
        GuestAsyncCb cb_gc;
        init_cb(&cb_gc, 0);
        CHECK(gc->lpVtbl->BeginSend(gc, (const BYTE *)"x", 1u, &cb_gc, NULL) == HR_HANDLE);
        free_cb(&cb_gc);
        CHECK(gc->lpVtbl->Close(gc) == HR_OK);
        gc->lpVtbl->Release(gc);

        // Explicit UDP port-range bounds: odd-start pair aligns to even/odd; port 0 rejected.
        DWORD odd_range[2] = { 49301u, 49320u };
        DWORD zero_range[2] = { 0u, 0u };
        DWORD uflags[2] = { 0u, 0u };
        void *usocks[2] = { NULL, NULL };
        CHECK(pCreateUdp(zero_range, 1, lo_sa, uflags, usocks, 1, NULL, NULL, NULL) == HR_MF_NET_UDP_BLOCKED);
        CHECK(pCreateUdp(odd_range, 1, lo_sa, uflags, usocks, 2, NULL, NULL, NULL) == HR_OK);
        ISocketObj *u0 = (ISocketObj *)usocks[0];
        ISocketObj *u1 = (ISocketObj *)usocks[1];
        CHECK(u0 != NULL && u1 != NULL);
        BYTE ua0[SOCKADDR_STORAGE_LEN], ua1[SOCKADDR_STORAGE_LEN];
        DWORD ul0 = SOCKADDR_STORAGE_LEN, ul1 = SOCKADDR_STORAGE_LEN;
        CHECK(u0->lpVtbl->GetOptions(u0, 0x65, ua0, &ul0) == HR_OK);
        CHECK(u1->lpVtbl->GetOptions(u1, 0x65, ua1, &ul1) == HR_OK);
        WORD up0 = get_be16(ua0 + 2);
        WORD up1 = get_be16(ua1 + 2);
        CHECK((up0 & 1u) == 0u && up0 >= 49302u && up1 == (WORD)(up0 + 1u));
        u0->lpVtbl->Close(u0);
        u1->lpVtbl->Close(u1);
        u0->lpVtbl->Release(u0);
        u1->lpVtbl->Release(u1);
    }

    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_host115");
    return 0;
}
