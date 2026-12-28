// Every numbered method uses an Oi2 DWORD input and HRESULT output.
// The guest supplies a local channel. No listener or external RPC endpoint.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oaidl.h>
#include <rpcproxy.h>

static const IID iid = {0x71ffe092,0x4809,0x467a,{0x96,0x0a,0x82,0x3a,0xd2,0x58,0xc0,0x51}};
static const IID factory_id = {0xd5f569d0,0x593b,0x101a,{0xb5,0x69,8,0,0x2b,0x2d,0xbf,0x7a}};
static ULONG refs = 1, calls, releases, request, reply;
static CStdPSFactoryBuffer factory;
static __typeof__(&NdrCStdStubBuffer_Release) drop_stub;

static ULONG WINAPI release_stub(IRpcStubBuffer *self) {
    return drop_stub(self, (IPSFactoryBuffer *)&factory);
}
static int WINAPI lookup(REFIID id, int *index) {
    if (memcmp(id,&iid,sizeof(iid))) return 0;
    *index = 0;
    return 1;
}
static ULONG WINAPI add(IRpcChannelBuffer *self) { (void)self; return ++refs; }
static ULONG WINAPI drop(IRpcChannelBuffer *self) { (void)self; return --refs; }
static HRESULT WINAPI allocate(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, REFIID id) {
    (void)self;
    if (msg->cbBuffer != sizeof(request) || memcmp(id,&iid,sizeof(iid))) return E_UNEXPECTED;
    msg->Buffer = &request;
    return S_OK;
}
static HRESULT WINAPI exchange(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg, ULONG *status) {
    (void)self;
    if (msg->Buffer != &request || msg->cbBuffer != sizeof(request)) return E_UNEXPECTED;
    if (msg->iMethod < 0x8003 || msg->iMethod > 0x8020) return E_INVALIDARG;
    reply = request * 3 + (msg->iMethod & 0xff);
    *status = 0;
    msg->Buffer = &reply;
    msg->cbBuffer = sizeof(reply);
    msg->dataRepresentation = NDR_LOCAL_DATA_REPRESENTATION;
    ++calls;
    return S_OK;
}
static HRESULT WINAPI free_message(IRpcChannelBuffer *self, RPCOLEMESSAGE *msg) {
    (void)self;
    if (msg->Buffer != &reply) return E_UNEXPECTED;
    ++releases;
    return S_OK;
}
static HRESULT WINAPI context(IRpcChannelBuffer *self, DWORD *kind, void **arg) {
    (void)self;
    *kind = MSHCTX_LOCAL;
    *arg = NULL;
    return S_OK;
}

typedef HRESULT(WINAPI *call_fn)(void *, ULONG);
typedef BOOL(WINAPI *connected_fn)(void *);
typedef HRESULT(WINAPI *decode_fn)(DWORD, UINT64, void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll"), com = LoadLibraryW(L"combase.dll");
    CHECK(com && rpc);
    __typeof__(&NdrDllGetClassObject) resolve = (void *)GetProcAddress(rpc,"NdrDllGetClassObject");
    drop_stub = (void *)GetProcAddress(rpc,"NdrCStdStubBuffer_Release");
    connected_fn connected = (void *)GetProcAddress(com,"CoIsHandlerConnected");
    decode_fn decode = (void *)GetProcAddress(com,"CoDecodeProxy");
    CHECK(resolve && drop_stub && connected && decode);
    static const BYTE proc[] = {0x33,0x64,3,0,24,0,4,0,4,0,4,2,0x48,0,8,0,9,0,0x70,0,16,0,8,0};
    BYTE formats[30][sizeof(proc)];
    unsigned short offsets[33] = {0};
    MIDL_STUB_DESC desc = {.Version = 0x50002};
    MIDL_SERVER_INFO server = {.pStubDesc=&desc,.ProcString=formats[0],.FmtStringOffset=offsets};
    MIDL_STUBLESS_PROXY_INFO info = {.pStubDesc=&desc,.ProcFormatString=formats[0],.FormatStringOffset=offsets};
    struct { const MIDL_STUBLESS_PROXY_INFO *info; const IID *id; void *slots[33]; } proxy = {
        &info,&iid,{(void *)GetProcAddress(rpc,"IUnknown_QueryInterface_Proxy"),
                    (void *)GetProcAddress(rpc,"IUnknown_AddRef_Proxy"),
                    (void *)GetProcAddress(rpc,"IUnknown_Release_Proxy")}};
    CHECK(proxy.slots[0] && proxy.slots[1] && proxy.slots[2]);
    call_fn direct[33] = {0}, forwarded[33] = {0};
    for (unsigned i=3;i<=32;++i) {
        char name[64];
        snprintf(name,sizeof(name),"ObjectStublessClient%u",i);
        direct[i] = (void *)GetProcAddress(com,name);
        snprintf(name,sizeof(name),"NdrProxyForwardingFunction%u",i);
        forwarded[i] = (void *)GetProcAddress(com,name);
        CHECK(direct[i] && forwarded[i]);
        proxy.slots[i] = (void *)-1;
        offsets[i] = (unsigned short)((i-3)*sizeof(proc));
        memcpy(formats[i-3],proc,sizeof(proc));
        formats[i-3][2] = (BYTE)i;
    }
    CInterfaceStubVtbl table = {{&iid,&server,33,NULL},{.Release=release_stub}};
    PCInterfaceProxyVtblList proxies[] = {(PCInterfaceProxyVtblList)&proxy,NULL};
    PCInterfaceStubVtblList stubs[] = {&table,NULL};
    PCInterfaceName names[] = {"ISample",NULL};
    ProxyFileInfo file = {proxies,stubs,names,NULL,lookup,1,2,NULL,0,0,0};
    const ProxyFileInfo *files[] = {&file,NULL};
    IPSFactoryBuffer *psf = NULL;
    IRpcProxyBuffer *buffer = NULL;
    IUnknown *object = NULL;
    CHECK(resolve(&iid,&factory_id,(void **)&psf,files,NULL,&factory) == S_OK && psf);
    CHECK(IPSFactoryBuffer_CreateProxy(psf,NULL,&iid,&buffer,(void **)&object) == S_OK);
    CHECK(object && buffer && !connected(object));
    IRpcChannelBufferVtbl methods = {.AddRef=add,.Release=drop,.GetBuffer=allocate,.GetDestCtx=context,
                                    .SendReceive=exchange,.FreeBuffer=free_message};
    IRpcChannelBuffer transport = {&methods};
    CHECK(IRpcProxyBuffer_Connect(buffer,&transport) == S_OK && refs == 2 && connected(object));
    UINT64 server_info[2] = {0x11,0x22};
    CHECK(decode(GetCurrentProcessId(),(UINT64)object,server_info) == E_NOTIMPL);
    CHECK(server_info[0] == 0x11 && server_info[1] == 0x22);
    void *wrapper[] = {forwarded,NULL,NULL,NULL,object};
    for (unsigned i=3;i<=32;++i) {
        CHECK(direct[i](object,21) == (HRESULT)(i+63));
        CHECK(forwarded[i](wrapper,52) == (HRESULT)(i+156));
    }
    CHECK(calls == 60 && releases == calls && refs == 2);
    HRESULT bad = HRESULT_FROM_WIN32(RPC_X_BAD_STUB_DATA);
    CHECK(direct[3](NULL,1) == bad && forwarded[32](object,2) == bad);
    wrapper[4] = wrapper;
    CHECK(forwarded[3](wrapper,1) == bad);
    wrapper[4] = object;
    offsets[32] = 0;
    CHECK(direct[32](object,2) == bad && forwarded[32](wrapper,2) == bad);
    CHECK(calls == 60 && releases == calls && refs == 2);
    offsets[32] = 29*sizeof(proc);
    IRpcProxyBuffer_Disconnect(buffer);
    CHECK(!connected(object) && refs == 1);
    CHECK(IUnknown_Release(object) == 1 && IRpcProxyBuffer_Release(buffer) == 0);
    CHECK(IPSFactoryBuffer_Release(psf) == 0);
    puts("PASS com_proxy");
    return 0;
}
