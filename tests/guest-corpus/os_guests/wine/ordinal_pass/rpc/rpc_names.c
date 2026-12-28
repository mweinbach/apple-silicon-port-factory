// Local namespace selects a live named interface and installs its pAutoHandle.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#define GET(f) __typeof__(&f) p##f = (void *)GetProcAddress(rpc, #f); CHECK(p##f)
static __typeof__(&I_RpcGetBuffer) allocate;
static void __RPC_STUB dispatch(PRPC_MESSAGE message) {
    if (message->BufferLength!=4) return;
    unsigned request=*(unsigned *)message->Buffer;
    if (!allocate(message)) *(unsigned *)message->Buffer=request+41;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc=LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(I_RpcGetBuffer);
    GET(RpcServerUseProtseqEpA);
    GET(RpcServerRegisterIf);
    GET(RpcServerListen);
    GET(I_RpcNsInterfaceExported);
    GET(I_RpcNsInterfaceUnexported);
    GET(RpcNsBindingInqEntryNameW);
    GET(I_RpcBindingToStaticStringBindingW);
    GET(RpcStringFreeW);
    GET(RpcBindingFree);
    GET(RpcMgmtStopServerListening);
    GET(RpcServerUnregisterIf);
    GET(NdrClientInitialize);
    GET(NdrNsGetBuffer);
    GET(NdrNsSendReceive);
    GET(NdrFreeBuffer);
    GET(NdrClientCall2);
    allocate=pI_RpcGetBuffer;
    RPC_DISPATCH_FUNCTION methods[]={dispatch};
    RPC_DISPATCH_TABLE table={1,methods,0};
    RPC_SERVER_INTERFACE spec = {
        .Length=sizeof(spec), .InterfaceId = {{.Data1=0x264830a9},{1,2}},
        .TransferSyntax={{0x8a885d04,0x1ceb,0x11c9,{0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}},{2,0}},
        .DispatchTable=&table, .DefaultManagerEpv=(RPC_MGR_EPV *)methods
    };
    WCHAR name[]=L"/.:/rpc-names";
    CHECK(pI_RpcNsInterfaceExported(3,name,&spec)==RPC_S_UNKNOWN_IF);
    CHECK(!pRpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc",2,(RPC_CSTR)"names",NULL));
    CHECK(!pRpcServerRegisterIf(&spec,NULL,NULL));
    CHECK(!pRpcServerListen(1,2,TRUE));
    CHECK(!pI_RpcNsInterfaceExported(3,name,&spec));
    CHECK(pI_RpcNsInterfaceExported(0,name,&spec)==RPC_S_ENTRY_ALREADY_EXISTS);
    RPC_MESSAGE m={0};
    MIDL_STUB_MESSAGE stub={0};
    RPC_BINDING_HANDLE client=NULL;
    MIDL_STUB_DESC desc={.RpcInterfaceInformation=&spec,.IMPLICIT_HANDLE_INFO={.pAutoHandle=&client}};
    pNdrClientInitialize(&m,&stub,&desc,0);
    unsigned char *bytes=pNdrNsGetBuffer(&stub,4,NULL);
    CHECK(bytes && client && m.Handle==client);
    *(unsigned *)bytes=8;
    pNdrNsSendReceive(&stub,bytes+4,&client);
    CHECK(stub.BufferLength==4 && *(unsigned *)stub.Buffer==49);
    pNdrFreeBuffer(&stub);
    CHECK(!pRpcBindingFree(&client) && !client);
    desc.Version=0x50002;
    // Automatic handle, [in] ULONG and a scalar ULONG return.
    const unsigned char procedure[]={
        0x33,0x40,0,0,16,0, 4,0,4,0,4,2,
        0x48,0,0,0,9,0, 0x70,0,8,0,9,0
    };
    CHECK(pNdrClientCall2(&desc,procedure,9).Simple==50 && client);
    RPC_BINDING_HANDLE saved=client;
    CHECK(!pI_RpcNsInterfaceUnexported(0,name,&spec));
    CHECK(pNdrClientCall2(&desc,procedure,10).Simple==51 && saved==client);
    CHECK(pI_RpcNsInterfaceUnexported(3,name,&spec)==RPC_S_ENTRY_NOT_FOUND);
    RPC_WSTR text=NULL;
    CHECK(!pRpcNsBindingInqEntryNameW(client,3,&text) && !wcscmp(text,name));
    CHECK(!pRpcStringFreeW(&text));
    CHECK(!pI_RpcBindingToStaticStringBindingW(client,&text) && !wcscmp(text,L"ncalrpc:[names]"));
    CHECK(!pRpcStringFreeW(&text));
    CHECK(!pRpcBindingFree(&client));
    CHECK(!pRpcMgmtStopServerListening(NULL) && !pRpcServerUnregisterIf(&spec,NULL,TRUE));
    puts("PASS rpc_names");
    return 0;
}
