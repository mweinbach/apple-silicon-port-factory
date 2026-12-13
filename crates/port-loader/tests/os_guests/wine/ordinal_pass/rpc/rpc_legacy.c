// NDR32 legacy wrappers and per-stub allocation scope.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <objidl.h>
#include <rpcproxy.h>
static HRESULT STDMETHODCALLTYPE destination(IRpcChannelBuffer *channel, DWORD *context, void **data) {
    *context=MSHCTX_INPROC;
    *data=channel;
    return S_OK;
}
#define GET(f) __typeof__(&f) p##f = (void *)GetProcAddress(rpc, #f); CHECK(p##f)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc=LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(NdrClientInitialize);
    GET(NdrServerInitialize);
    GET(NdrServerInitializeMarshall);
    GET(NdrServerInitializeUnmarshall);
    GET(NdrServerInitializePartial);
    GET(NdrRpcSsEnableAllocate);
    GET(NdrRpcSsDisableAllocate);
    GET(NdrRpcSsDefaultAllocate);
    GET(NdrRpcSsDefaultFree);
    GET(NdrAllocate);
    GET(RpcSsAllocate);
    GET(RpcSsFree);
    GET(RpcSsGetThreadHandle);
    GET(NdrUserMarshalSimpleTypeConvert);
    GET(NdrGetDcomProtocolVersion);
    GET(NdrStubInitialize);
    GET(NdrNsGetBuffer);
    GET(NdrFreeBuffer);
    GET(RpcBindingFromStringBindingA);
    GET(RpcBindingFree);
    RPC_MESSAGE m={0};
    MIDL_STUB_MESSAGE stub={0};
    MIDL_STUB_DESC d={.pfnAllocate=pNdrRpcSsDefaultAllocate,.pfnFree=pNdrRpcSsDefaultFree};
    pNdrClientInitialize(&m,&stub,&d,2);
    CHECK(m.ProcNum==(2|RPC_FLAGS_VALID_BIT) && stub.StubDesc==&d && stub.IsClient);
    RPC_BINDING_HANDLE client=NULL;
    CHECK(!pRpcBindingFromStringBindingA((RPC_CSTR)"ncalrpc:[local]",&client));
    CHECK(pNdrNsGetBuffer(&stub,4,client) && stub.Buffer && stub.fBufferValid && m.Handle==client);
    pNdrFreeBuffer(&stub);
    CHECK(!stub.fBufferValid && !pRpcBindingFree(&client));
    unsigned char input[6]={0}, output[16]={0};
    m.Buffer=input;
    m.BufferLength=6;
    pNdrServerInitialize(&m,&stub,&d);
    CHECK(!stub.IsClient && stub.Buffer==input && stub.BufferEnd==input+6);
    pNdrServerInitializePartial(&m,&stub,&d,4);
    CHECK(stub.RpcMsg==&m && stub.BufferEnd==input+6);
    pNdrServerInitializeUnmarshall(&stub,&d,&m);
    CHECK(stub.BufferStart==input && stub.StubDesc==&d);
    m.Buffer=output;
    m.BufferLength=16;
    pNdrServerInitializeMarshall(&m,&stub);
    CHECK(stub.Buffer==output && stub.BufferEnd==output+16 && stub.BufferLength==16);
    RPC_VERSION version={0x1111,0x2222};
    CHECK(pNdrGetDcomProtocolVersion(&stub,&version)==RPC_S_CANNOT_SUPPORT && version.MajorVersion==0x1111);
    void *block=stub.pfnAllocate(9);
    CHECK(block);
    memset(block,0x37,9);
    stub.pfnFree(block);
    CHECK(!pRpcSsGetThreadHandle());
    pNdrRpcSsEnableAllocate(&stub);
    CHECK(pRpcSsGetThreadHandle() && stub.pfnAllocate==pRpcSsAllocate && stub.pfnFree==pRpcSsFree);
    unsigned char *node=pNdrAllocate(&stub,37);
    CHECK(node && stub.pMemoryList);
    node[36]=0xa5;
    pNdrRpcSsDisableAllocate(&stub);
    CHECK(!pRpcSsGetThreadHandle() && !stub.pMemoryList && stub.pfnFree==pNdrRpcSsDefaultFree);
    ULONG flags=3;
    uint64_t wire[]={0x5a5a5a5a5a5a5a5aULL,0x230100000000f87fULL};
    CHECK(pNdrUserMarshalSimpleTypeConvert(&flags,(unsigned char *)wire+3,USER_MARSHAL_FC_DOUBLE)
          == (unsigned char *)(wire+2));
    CHECK(wire[0]==0x5a5a5a5a5a5a5a5aULL && wire[1]==0x7ff8000000000123ULL);
    flags |= 0x10u << 16;
    pNdrUserMarshalSimpleTypeConvert(&flags,(unsigned char *)(wire+1),USER_MARSHAL_FC_DOUBLE);
    CHECK(wire[1]==0x7ff8000000000123ULL);
    IRpcChannelBufferVtbl table={.GetDestCtx=destination};
    IRpcChannelBuffer channel={.lpVtbl=&table};
    pNdrStubInitialize(&m,&stub,&d,&channel);
    CHECK(!pNdrGetDcomProtocolVersion(&stub,&version) && version.MajorVersion==5 && version.MinorVersion==3);
    table.GetDestCtx=NULL;
    version.MajorVersion=7;
    CHECK(pNdrGetDcomProtocolVersion(&stub,&version)==RPC_S_CANNOT_SUPPORT && version.MajorVersion==7);
    puts("PASS rpc_legacy");
    return 0;
}
