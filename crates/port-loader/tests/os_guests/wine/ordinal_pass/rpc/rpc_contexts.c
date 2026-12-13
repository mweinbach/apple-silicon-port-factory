// Client context ownership, server round trip and association rundown.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <rpcasync.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)
static __typeof__(&I_RpcGetBuffer) allocate;
static __typeof__(&NDRSContextUnmarshallEx) unpack;
static __typeof__(&NDRSContextMarshallEx) pack;
static __typeof__(&RpcSsContextLockExclusive) lock_context;
static __typeof__(&I_RpcGetCurrentCallHandle) current;
static unsigned value, dropped;

static void WINAPI rundown(void *ptr) {
    if (ptr == &value && !current()) ++dropped;
}
static void __RPC_STUB dispatch(PRPC_MESSAGE message) {
    if (message->BufferLength != cbNDRContext) return;
    NDR_SCONTEXT handle = unpack(message->Handle, message->Buffer, message->DataRepresentation);
    if (!handle) return;
    if (!*NDRSContextValue(handle)) {
        *NDRSContextValue(handle) = &value;
        ++value;
    } else if (*NDRSContextValue(handle) == &value && !lock_context(NULL, &value)) {
        value += 10;
    } else return;
    if (!allocate(message)) pack(message->Handle, handle, message->Buffer, rundown);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcServerUseProtseqEpA);
    GET(RpcServerRegisterIf);
    GET(RpcServerUnregisterIfEx);
    GET(RpcServerInqBindings);
    GET(RpcBindingVectorFree);
    GET(RpcServerListen);
    GET(RpcMgmtStopServerListening);
    GET(RpcMgmtWaitServerListen);
    GET(I_RpcGetCurrentCallHandle);
    GET(I_RpcGetBuffer);
    GET(I_RpcSendReceive);
    GET(I_RpcFreeBuffer);
    GET(NDRSContextUnmarshallEx);
    GET(NDRSContextMarshallEx);
    GET(RpcSsContextLockExclusive);
    GET(NDRCContextUnmarshall);
    GET(NDRCContextMarshall);
    GET(NDRCContextBinding);
    GET(RpcSsGetContextBinding);
    GET(RpcSmDestroyClientContext);
    current = pI_RpcGetCurrentCallHandle;
    allocate = pI_RpcGetBuffer;
    pack = pNDRSContextMarshallEx;
    unpack = pNDRSContextUnmarshallEx;
    lock_context = pRpcSsContextLockExclusive;
    RPC_DISPATCH_FUNCTION methods[] = {dispatch};
    RPC_DISPATCH_TABLE table = {1, methods, 0};
    RPC_SERVER_INTERFACE spec = {
        .Length = sizeof(spec), .InterfaceId = {{.Data1=0x5544abcd}, {2, 0}},
        .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}}, {2,0}},
        .DispatchTable = &table, .DefaultManagerEpv = (RPC_MGR_EPV *)methods,
    };
    CHECK(!pRpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 3, (RPC_CSTR)"ctx", NULL));
    CHECK(!pRpcServerRegisterIf(&spec, NULL, NULL));
    RPC_BINDING_VECTOR *v = NULL;
    CHECK(!pRpcServerInqBindings(&v) && v && v->Count == 1);
    CHECK(!pRpcServerListen(1, 3, TRUE));
    RPC_MESSAGE m = {.Handle=v->BindingH[0], .DataRepresentation=0x10,
                     .BufferLength=cbNDRContext, .RpcInterfaceInformation=&spec};
    CHECK(!allocate(&m));
    memset(m.Buffer, 0, cbNDRContext);
    CHECK(!pI_RpcSendReceive(&m) && value == 1 && !dropped);
    NDR_CCONTEXT cc = NULL;
    pNDRCContextUnmarshall(&cc, m.Handle, m.Buffer, m.DataRepresentation);
    CHECK(cc && !pI_RpcFreeBuffer(&m));
    CHECK(!pRpcBindingVectorFree(&v) && !dropped);
    RPC_BINDING_HANDLE retained = NULL;
    CHECK(!pRpcSsGetContextBinding(cc, &retained) && retained && retained != m.Handle);
    CHECK(pNDRCContextBinding(cc) == retained);
    m.Handle = retained;
    CHECK(!allocate(&m));
    pNDRCContextMarshall(cc, m.Buffer);
    CHECK(!pI_RpcSendReceive(&m) && value == 11 && !dropped);
    CHECK(!pI_RpcFreeBuffer(&m));
    CHECK(!pRpcSmDestroyClientContext(&cc) && !cc && dropped == 1);
    RPC_BINDING_HANDLE sentinel = (void *)1;
    CHECK(pRpcSsGetContextBinding(NULL, &sentinel) == RPC_X_SS_CONTEXT_MISMATCH);
    CHECK(sentinel == (void *)1);
    CHECK(!pRpcServerUnregisterIfEx(&spec, NULL, TRUE) && dropped == 1);
    CHECK(!pRpcMgmtStopServerListening(NULL));
    CHECK(!pRpcMgmtWaitServerListen());
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_contexts");
    return 0;
}
