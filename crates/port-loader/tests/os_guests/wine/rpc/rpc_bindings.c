// Local-only RPC descriptors and ownership. No transport calls.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <stddef.h>
#define GET(fn)                                               \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); \
    CHECK(p##fn)

static int rpc_binding_probe(void) {
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    GET(RpcBindingFromStringBindingA);
    GET(RpcBindingCopy);
    GET(RpcBindingReset);
    GET(RpcBindingToStringBindingW);
    GET(RpcBindingVectorFree);
    GET(RpcBindingSetOption);
    GET(RpcBindingInqOption);
    GET(RpcMgmtSetComTimeout);
    GET(RpcMgmtInqComTimeout);
    GET(RpcStringBindingComposeA);
    GET(I_RpcAllocate);
    RPC_BINDING_HANDLE h, copy;
    CHECK(pRpcBindingFromStringBindingA((RPC_CSTR) "ncalrpc:.[offline]", &h) == RPC_S_OK);
    CHECK(pRpcStringBindingComposeA((RPC_CSTR) "bad-uuid", (RPC_CSTR) "ncalrpc", NULL, NULL, NULL, NULL) ==
          RPC_S_INVALID_STRING_UUID);
    CHECK(pRpcBindingToStringBindingW(h, NULL) == RPC_S_OK);
    unsigned char raw[6];
    memset(raw, 0x5a, sizeof(raw));
    unsigned int timeout;
    CHECK(pRpcMgmtInqComTimeout(h, (unsigned int *)(raw + 1)) == RPC_S_OK);
    memcpy(&timeout, raw + 1, 4);
    CHECK(timeout == RPC_C_BINDING_DEFAULT_TIMEOUT && raw[0] == 0x5a && raw[5] == 0x5a);
    CHECK(pRpcMgmtSetComTimeout(h, RPC_C_BINDING_INFINITE_TIMEOUT) == RPC_S_OK);
    CHECK(pRpcMgmtSetComTimeout(h, 11) == RPC_S_INVALID_TIMEOUT);
    CHECK(pRpcBindingCopy(h, &copy) == RPC_S_OK);
    CHECK(pRpcMgmtSetComTimeout(h, 1) == RPC_S_OK);
    CHECK(pRpcBindingReset(copy) == RPC_S_OK);
    CHECK(pRpcMgmtInqComTimeout(copy, &timeout) == RPC_S_OK && timeout == RPC_C_BINDING_INFINITE_TIMEOUT);
    ULONG_PTR option = ~(ULONG_PTR)0;
    CHECK(pRpcBindingSetOption(h, RPC_C_OPT_DONT_LINGER, 1) == RPC_S_WRONG_KIND_OF_BINDING);
    CHECK(pRpcBindingSetOption(h, RPC_C_OPT_CALL_TIMEOUT, 1000) == RPC_S_CANNOT_SUPPORT);
    CHECK(pRpcBindingInqOption(h, RPC_C_OPT_CALL_TIMEOUT, &option) == RPC_S_CANNOT_SUPPORT);
    CHECK(option == ~(ULONG_PTR)0);
    _Static_assert(offsetof(RPC_BINDING_VECTOR, BindingH) == 8, "Win64 binding vector");
    RPC_BINDING_HANDLE members[] = {copy, NULL, h, NULL};
    RPC_BINDING_VECTOR *v = pI_RpcAllocate(8 + sizeof(members));
    CHECK(v);
    v->Count = 4;
    memcpy((BYTE *)v + 8, members, sizeof(members));
    CHECK(pRpcBindingVectorFree(&v) == RPC_S_OK && v == NULL);
    CHECK(pRpcBindingReset(h) == RPC_S_INVALID_BINDING);
    CHECK(pRpcMgmtInqComTimeout(copy, &timeout) == RPC_S_INVALID_BINDING);
    CHECK(FreeLibrary(rpc));
    return 0;
}
#undef GET

int main(void) {
    CHECK(rpc_binding_probe() == 0);
    puts("PASS rpc_bindings");
    return 0;
}
