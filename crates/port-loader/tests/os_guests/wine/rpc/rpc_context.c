// Local rpcrt4 client context lifecycle, compiled against the Win64 declarations.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>

#define RPC_BIND(name)                                                                  \
    __typeof__(&name) p_##name = (__typeof__(&name))(void *)GetProcAddress(rpc, #name); \
    CHECK(p_##name != NULL)

int main(void) {
    _Static_assert(sizeof(NDR_CCONTEXT) == 8 && cbNDRContext == 20, "Win64 NDR32");
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    RPC_BIND(RpcBindingFromStringBindingA);
    RPC_BIND(RpcBindingToStringBindingA);
    RPC_BIND(RpcBindingReset);
    RPC_BIND(RpcBindingFree);
    RPC_BIND(RpcStringFreeA);
    RPC_BIND(NDRCContextBinding);
    RPC_BIND(NDRCContextMarshall);
    RPC_BIND(NDRCContextUnmarshall);
    RPC_BIND(NdrClientContextMarshall);
    RPC_BIND(NdrClientContextUnmarshall);
    RPC_BIND(NdrContextHandleSize);
    RPC_BIND(RpcSmDestroyClientContext);
    RPC_BIND(RpcSsDestroyClientContext);
    RPC_BIND(NdrClientInitializeNew);
    RPC_BIND(NdrGetBuffer);
    RPC_BIND(NdrFreeBuffer);

    RPC_BINDING_HANDLE source = NULL;
    unsigned char endpoint[] = "ncalrpc:[context-test]";
    CHECK(!p_RpcBindingFromStringBindingA(endpoint, &source) && source);
    unsigned char wire[22], out[22];
    memset(wire, 0xaa, sizeof(wire));
    memset(out, 0xbb, sizeof(out));
    for (unsigned i = 1; i <= 20; ++i)
        wire[i] = (unsigned char)i;
    NDR_CCONTEXT ctx = NULL, alias = NULL;
    p_NDRCContextUnmarshall(&ctx, source, wire + 1, NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(ctx);
    RPC_BINDING_HANDLE stored = p_NDRCContextBinding(ctx);
    CHECK(stored && stored != source && !p_RpcBindingReset(source));
    RPC_CSTR rendered = NULL;
    CHECK(!p_RpcBindingToStringBindingA(stored, &rendered) && rendered);
    CHECK(!strcmp((char *)rendered, (char *)endpoint));
    CHECK(!p_RpcStringFreeA(&rendered));
    p_NDRCContextMarshall(ctx, out + 1);
    CHECK(!memcmp(out + 1, wire + 1, 20) && out[0] == 0xbb && out[21] == 0xbb);

    MIDL_STUB_MESSAGE stub = {0};
    MIDL_STUB_DESC desc = {0};
    RPC_MESSAGE msg = {0};
    unsigned char format[] = {0x30, 0x80, 0, 0};
    p_NdrClientInitializeNew(&msg, &stub, &desc, 1);
    stub.BufferLength = 1;
    p_NdrContextHandleSize(&stub, (unsigned char *)&ctx, format);
    CHECK(stub.BufferLength == 24);
    unsigned char *buffer = p_NdrGetBuffer(&stub, 25, stored);
    CHECK(buffer && buffer == stub.Buffer);
    memset(buffer, 0x55, 25);
    stub.Buffer = buffer + 1;
    p_NdrClientContextMarshall(&stub, ctx, 1);
    CHECK(stub.Buffer == buffer + 24 && buffer[0] == 0x55 && buffer[24] == 0x55);
    CHECK(!buffer[1] && !buffer[2] && !buffer[3] && !memcmp(buffer + 4, wire + 1, 20));
    stub.Buffer = buffer + 1;
    stub.BufferStart = buffer;
    stub.BufferEnd = buffer + 24;
    p_NdrClientContextUnmarshall(&stub, &alias, stored);
    CHECK(alias == ctx && stub.Buffer == buffer + 24);
    p_NdrFreeBuffer(&stub);
    CHECK(!p_RpcSmDestroyClientContext(&ctx) && !ctx);
    CHECK(p_RpcSmDestroyClientContext(&alias) == RPC_X_SS_CONTEXT_MISMATCH && !alias);

    p_NDRCContextUnmarshall(&ctx, source, wire + 1, NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(ctx);
    p_RpcSsDestroyClientContext(&ctx);
    CHECK(!ctx);
    p_NDRCContextUnmarshall(&ctx, source, wire + 1, NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(ctx);
    p_NDRCContextMarshall(NULL, out + 1);
    unsigned char nil[20] = {0};
    CHECK(!memcmp(out + 1, nil, 20));
    p_NDRCContextUnmarshall(&ctx, source, out + 1, NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(!ctx && !p_RpcBindingFree(&source));
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_context");
    return 0;
}
