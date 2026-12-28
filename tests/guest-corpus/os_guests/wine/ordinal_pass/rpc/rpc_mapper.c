// Process-local registration, version filtering, snapshot ownership and resolution.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)
_Static_assert(sizeof(RPC_SERVER_INTERFACE) == 96, "Win64 RPC_SERVER_INTERFACE");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    GET(RpcBindingFromStringBindingA);
    GET(RpcBindingToStringBindingA);
    GET(RpcBindingReset);
    GET(RpcBindingFree);
    GET(RpcStringFreeA);
    GET(RpcStringFreeW);
    GET(RpcEpRegisterA);
    GET(RpcEpRegisterNoReplaceW);
    GET(RpcEpResolveBinding);
    GET(RpcEpUnregister);
    GET(RpcMgmtEpEltInqBegin);
    GET(RpcMgmtEpEltInqNextW);
    GET(RpcMgmtEpEltInqDone);
    GET(RpcMgmtEpUnregister);

    RPC_SERVER_INTERFACE spec = {
        .Length = sizeof(spec),
        .InterfaceId = {{0x76543210, 1, 2, {3,4,5,6,7,8,9,10}}, {2,5}},
        .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}}, {2,0}},
    };
    RPC_BINDING_VECTOR a = {.Count = 1}, b = {.Count = 1};
    RPC_BINDING_HANDLE client;
    CHECK(!pRpcBindingFromStringBindingA((RPC_CSTR)"ncalrpc:.[one]", &a.BindingH[0]));
    CHECK(!pRpcBindingFromStringBindingA((RPC_CSTR)"ncalrpc:.[two]", &b.BindingH[0]));
    CHECK(!pRpcBindingFromStringBindingA((RPC_CSTR)"ncalrpc:", &client));
    CHECK(pRpcEpResolveBinding(client, &spec) == EPT_S_NOT_REGISTERED);
    CHECK(!pRpcEpRegisterA(&spec, &a, NULL, (RPC_CSTR)"first"));
    CHECK(!pRpcEpRegisterNoReplaceW(&spec, &b, NULL, L"second"));
    RPC_IF_ID id = {.Uuid = spec.InterfaceId.SyntaxGUID, .VersMajor = 2, .VersMinor = 3};
    RPC_EP_INQ_HANDLE ctx = (void *)1;
    CHECK(pRpcMgmtEpEltInqBegin(NULL, RPC_C_EP_MATCH_BY_IF, &id, 99, NULL, &ctx) == RPC_S_INVALID_VERS_OPTION);
    CHECK(ctx == (void *)1);
    CHECK(!pRpcMgmtEpEltInqBegin(NULL, RPC_C_EP_MATCH_BY_IF, &id, RPC_C_VERS_COMPATIBLE, NULL, &ctx));
    CHECK(!pRpcEpUnregister(&spec, &a, NULL));
    CHECK(pRpcEpUnregister(&spec, &a, NULL) == EPT_S_NOT_REGISTERED);
    CHECK(!pRpcEpResolveBinding(client, &spec));
    RPC_CSTR text = NULL;
    CHECK(!pRpcBindingToStringBindingA(client, &text));
    CHECK(!strcmp((char *)text, "ncalrpc:[two]"));
    CHECK(!pRpcStringFreeA(&text));
    id.VersMinor = 5;
    CHECK(!pRpcMgmtEpUnregister(NULL, &id, b.BindingH[0], NULL));
    CHECK(!pRpcBindingReset(client));
    CHECK(pRpcEpResolveBinding(client, &spec) == EPT_S_NOT_REGISTERED);
    for (int i = 0; i < 2; ++i) {
        RPC_IF_ID out;
        RPC_WSTR label;
        RPC_BINDING_HANDLE h;
        UUID object, nil = {0};
        CHECK(!pRpcMgmtEpEltInqNextW(ctx, &out, &h, &object, &label));
        CHECK(!memcmp(&out, &id, sizeof(id)) && !memcmp(&object, &nil, sizeof(nil)));
        CHECK(!wcscmp(label, i ? L"second" : L"first"));
        CHECK(!pRpcStringFreeW(&label) && !pRpcBindingFree(&h));
    }
    RPC_WSTR label = (void *)1;
    CHECK(pRpcMgmtEpEltInqNextW(ctx, &id, NULL, NULL, &label) == RPC_X_NO_MORE_ENTRIES);
    CHECK(label == (void *)1);
    CHECK(!pRpcMgmtEpEltInqDone(&ctx) && !ctx);
    CHECK(!pRpcBindingFree(&client) && !pRpcBindingFree(&a.BindingH[0]) && !pRpcBindingFree(&b.BindingH[0]));
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_mapper");
    return 0;
}
