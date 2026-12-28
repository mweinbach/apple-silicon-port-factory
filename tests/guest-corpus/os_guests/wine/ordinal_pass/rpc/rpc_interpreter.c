// A real ncalrpc manager invoked via checked Win64 MIDL procedure strings.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <rpcasync.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)
static __typeof__(&I_RpcGetCurrentCallHandle) current;
static __typeof__(&RpcAsyncCompleteCall) complete;
static __typeof__(&RpcAsyncAbortCall) abort_call;
static unsigned calls, faults;
static uint64_t WINAPI sync_method(RPC_BINDING_HANDLE handle, ULONG input, uint64_t *output) {
    if (handle != current()) return 0;
    ++calls;
    *output = UINT64_C(0xa2b3000000000000) + input;
    return UINT64_C(0x7384000000000000) + input * 2;
}
// The binding plus twelve integer/pointer slots exercise the Win64
// dispatcher beyond both the register window and the eight-slot ABI.
static uint64_t WINAPI wide_method(RPC_BINDING_HANDLE handle,
        uint64_t a, uint64_t b, uint64_t c, uint64_t d, uint64_t e, uint64_t f,
        uint64_t g, uint64_t h, uint64_t i, uint64_t j, uint64_t k, uint64_t l) {
    if (handle!=current() || a!=1 || b!=2 || c!=3 || d!=4 || e!=5 || f!=6 ||
        g!=7 || h!=8 || i!=9 || j!=10 || k!=11) return 0;
    return l+42;
}
static void WINAPI async_method(PRPC_ASYNC_STATE state, RPC_BINDING_HANDLE handle,
                                ULONG input, uint64_t *output) {
    if (handle != current() || !state || !state->RuntimeInfo) return;
    if (input == 31) {
        if (!abort_call(state, RPC_S_ACCESS_DENIED)) ++faults;
        return;
    }
    uint64_t result = sync_method(handle,input,output);
    if (complete(state,&result)) ++faults;
}

static const unsigned char formats[] = {
    // Explicit primitive binding, [in] ULONG, [out] hyper*, hyper result.
    0,0x40,0,0,32,0, 0x32,0,0,0, 4,0,16,0,4,3,
    0x48,0,8,0,9,0, 0x50,0x21,16,0,11,0, 0x70,0,24,0,11,0,
    // Async method adds RPC_ASYNC_STATE* in RCX and moves binding to RDX.
    0,0x40,1,0,40,0, 0x32,0,8,0, 4,0,16,0,0x84,3,
    0x48,0,16,0,9,0, 0x50,0x21,24,0,11,0, 0x70,0,32,0,11,0,
    // A 13-slot explicit binding manager with a 64-bit result.
    0,0x40,2,0,112,0, 0x32,0,0,0, 96,0,8,0,4,13,
    0x48,0,8,0,11,0, 0x48,0,16,0,11,0, 0x48,0,24,0,11,0,
    0x48,0,32,0,11,0, 0x48,0,40,0,11,0, 0x48,0,48,0,11,0,
    0x48,0,56,0,11,0, 0x48,0,64,0,11,0, 0x48,0,72,0,11,0,
    0x48,0,80,0,11,0, 0x48,0,88,0,11,0, 0x48,0,96,0,11,0,
    0x70,0,104,0,11,0,
};
static const unsigned short offsets[] = {0,34,68};
_Static_assert(sizeof(MIDL_SYNTAX_INFO)==80 && sizeof(MIDL_SERVER_INFO)==64, "Win64 MIDL");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcServerUseProtseqEpA);
    GET(RpcServerRegisterIf);
    GET(RpcServerUnregisterIf);
    GET(RpcServerInqBindings);
    GET(RpcBindingVectorFree);
    GET(RpcServerListen);
    GET(RpcMgmtStopServerListening);
    GET(RpcMgmtWaitServerListen);
    GET(I_RpcGetCurrentCallHandle);
    GET(RpcAsyncInitializeHandle);
    GET(RpcAsyncCompleteCall);
    GET(RpcAsyncAbortCall);
    GET(RpcAsyncGetCallStatus);
    GET(NdrServerCallAll);
    GET(NdrAsyncServerCall);
    GET(NdrClientCall2);
    GET(NdrClientCall3);
    GET(NdrAsyncClientCall);
    GET(Ndr64AsyncClientCall);
    current = pI_RpcGetCurrentCallHandle;
    complete = pRpcAsyncCompleteCall;
    abort_call = pRpcAsyncAbortCall;

    RPC_DISPATCH_FUNCTION methods[] = {pNdrServerCallAll,pNdrAsyncServerCall,pNdrServerCallAll};
    RPC_DISPATCH_TABLE table = {3, methods, 0};
    void *epv[] = {(void *)sync_method, (void *)async_method, (void *)wide_method};
    RPC_SERVER_INTERFACE spec = {
        .Length = sizeof(spec), .InterfaceId = {{.Data1=0x55abcd10}, {1, 0}},
        .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}}, {2,0}},
        .DispatchTable = &table, .DefaultManagerEpv = (RPC_MGR_EPV *)epv,
    };
    MIDL_STUB_DESC desc = {.RpcInterfaceInformation=&spec, .Version=0x50002};
    MIDL_SYNTAX_INFO syntaxes[2] = {{0}};
    syntaxes[1].TransferSyntax = spec.TransferSyntax;
    syntaxes[1].FmtStringOffset = offsets;
    syntaxes[1].ProcString = formats;
    MIDL_SERVER_INFO server = {.pStubDesc=&desc,.DispatchTable=(const SERVER_ROUTINE *)epv,
                               .ProcString=formats,.FmtStringOffset=offsets,.nCount=2,.pSyntaxInfo=syntaxes};
    spec.InterpreterInfo = &server;
    MIDL_STUBLESS_PROXY_INFO proxy = {.pStubDesc=&desc,.nCount=2,.pSyntaxInfo=syntaxes};
    CHECK(!pRpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 3, (RPC_CSTR)"oi2", NULL));
    CHECK(!pRpcServerRegisterIf(&spec, NULL, NULL));
    RPC_BINDING_VECTOR *v = NULL;
    CHECK(!pRpcServerInqBindings(&v) && v && v->Count == 1);
    CHECK(!pRpcServerListen(1, 3, TRUE));

    RPC_BINDING_HANDLE client = v->BindingH[0];
    uint64_t output = 0;
    uint64_t ret = pNdrClientCall2(&desc,formats,client,8,&output).Simple;
    CHECK(ret == UINT64_C(0x7384000000000010) && output == UINT64_C(0xa2b3000000000008));
    ret = pNdrClientCall3(&proxy,0,NULL,client,9,&output).Simple;
    CHECK(ret == UINT64_C(0x7384000000000012) && output == UINT64_C(0xa2b3000000000009));
    RPC_ASYNC_STATE state = {0};
    CHECK(!pRpcAsyncInitializeHandle(&state,sizeof(state)));
    output = 0xcccc;
    pNdrAsyncClientCall(&desc,formats+34,&state,client,10,&output);
    CHECK(!pRpcAsyncGetCallStatus(&state) && output == 0xcccc);
    CHECK(complete(&state,NULL) == RPC_S_INVALID_ARG && output == 0xcccc);
    CHECK(!complete(&state,&ret) && !state.RuntimeInfo && !state.StubInfo);
    CHECK(ret == UINT64_C(0x7384000000000014) && output == UINT64_C(0xa2b300000000000a));
    pNdr64AsyncClientCall(&proxy,1,NULL,&state,client,11,&output);
    CHECK(!complete(&state,&ret));
    CHECK(ret == UINT64_C(0x7384000000000016) && output == UINT64_C(0xa2b300000000000b));
    pNdr64AsyncClientCall(&proxy,1,NULL,&state,client,31,&output);
    CHECK(pRpcAsyncGetCallStatus(&state) == RPC_S_ACCESS_DENIED);
    CHECK(complete(&state,&ret) == RPC_S_ACCESS_DENIED && faults == 1 && calls == 4);
    CHECK(ret == UINT64_C(0x7384000000000016) && output == UINT64_C(0xa2b300000000000b));
    ret = pNdrClientCall3(&proxy,2,NULL,client,1ULL,2ULL,3ULL,4ULL,5ULL,6ULL,7ULL,
                          8ULL,9ULL,10ULL,11ULL,UINT64_C(0x1234567800000000)).Simple;
    CHECK(ret==UINT64_C(0x123456780000002a));
    CHECK(!current());
    CHECK(!pRpcServerUnregisterIf(&spec, NULL, FALSE));
    CHECK(!pRpcMgmtStopServerListening(NULL));
    CHECK(!pRpcMgmtWaitServerListen());
    CHECK(!pRpcBindingVectorFree(&v));
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_interpreter");
    return 0;
}
