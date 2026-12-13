// Local descriptors and principal metadata. No transport, credentials or account changes.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcBindingFromStringBindingA);
    GET(RpcBindingInqObject);
    GET(RpcBindingSetObject);
    GET(I_RpcBindingCopy);
    GET(RpcBindingFree);
    GET(RpcBindingToStringBindingA);
    GET(RpcStringFreeA);
    GET(RpcStringFreeW);
    GET(RpcBindingSetAuthInfoA);
    GET(RpcBindingInqAuthInfoExW);
    GET(RpcBindingInqAuthClientA);
    GET(RpcBindingServerFromClient);
    GET(I_RpcNsBindingSetEntryNameA);
    GET(RpcNsBindingInqEntryNameW);
    GET(RpcServerInqDefaultPrincNameW);
    GET(RpcServerRegisterAuthInfoA);
    GET(RpcMgmtInqServerPrincNameW);
    GET(RpcImpersonateClient);
    GET(RpcRevertToSelfEx);
    GET(RpcRevertToSelf);
    RPC_BINDING_HANDLE a, b, invalid = (void *)1;
    CHECK(!pRpcBindingFromStringBindingA((RPC_CSTR)"ncalrpc:.[object]", &a));
    UUID id = {0x01020304, 0x0506, 0x0708, {0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0, 1}};
    BYTE raw[18];
    memset(raw, 0x55, sizeof(raw));
    CHECK(!pRpcBindingSetObject(a, &id));
    CHECK(!pI_RpcBindingCopy(a, &b));
    CHECK(!pRpcBindingSetObject(a, NULL));
    CHECK(!pRpcBindingInqObject(b, (UUID *)(raw + 1)));
    CHECK(!memcmp(raw + 1, &id, 16) && raw[0] == 0x55 && raw[17] == 0x55);
    RPC_CSTR text;
    CHECK(!pRpcBindingToStringBindingA(b, &text));
    CHECK(!strcmp((const char *)text, "01020304-0506-0708-aabb-ccddeeff0001@ncalrpc:.[object]"));
    CHECK(!pRpcStringFreeA(&text) && !text);
    CHECK(!pI_RpcNsBindingSetEntryNameA(b, 3, (RPC_CSTR)"/.:/test"));
    RPC_WSTR wide = (void *)1;
    CHECK(pRpcNsBindingInqEntryNameW(a, 3, &wide) == RPC_S_NO_ENTRY_NAME && wide == (void *)1);
    CHECK(!pRpcNsBindingInqEntryNameW(b, 3, &wide) && !wcscmp(wide, L"/.:/test"));
    CHECK(!pRpcStringFreeW(&wide));
    ULONG level = 0x12345678, service = 0, authz = 0;
    CHECK(pRpcBindingInqAuthInfoExW(a, &wide, &level, NULL, NULL, NULL, 1, NULL) == RPC_S_BINDING_HAS_NO_AUTH);
    CHECK(level == 0x12345678 && !wide);
    CHECK(!pRpcBindingSetAuthInfoA(a, (RPC_CSTR)"local", RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                                  RPC_C_AUTHN_WINNT, NULL, RPC_C_AUTHZ_NAME));
    CHECK(pRpcBindingSetAuthInfoA(a, NULL, 7, RPC_C_AUTHN_WINNT, NULL, 0) == RPC_S_UNKNOWN_AUTHN_LEVEL);
    CHECK(!pRpcBindingInqAuthInfoExW(a, &wide, &level, &service, NULL, &authz, 1, NULL));
    CHECK(level == 6 && service == RPC_C_AUTHN_WINNT && authz == RPC_C_AUTHZ_NAME && !wcscmp(wide, L"local"));
    CHECK(!pRpcStringFreeW(&wide));
    CHECK(pRpcBindingInqAuthClientA(a, NULL, &text, NULL, NULL, NULL) == RPC_S_INVALID_BINDING && !text);
    CHECK(pRpcBindingServerFromClient(a, &invalid) == RPC_S_INVALID_BINDING && invalid == (void *)1);
    CHECK(pRpcImpersonateClient(a) == RPC_S_WRONG_KIND_OF_BINDING);
    CHECK(pRpcRevertToSelfEx(a) == RPC_S_WRONG_KIND_OF_BINDING);
    CHECK(pRpcRevertToSelf() == RPC_S_INVALID_BINDING);
    CHECK(pRpcServerInqDefaultPrincNameW(0, &wide) == RPC_S_UNKNOWN_AUTHN_SERVICE && !wide);
    CHECK(!pRpcServerInqDefaultPrincNameW(RPC_C_AUTHN_WINNT, &wide) && wcschr(wide, L'\\'));
    CHECK(!pRpcStringFreeW(&wide));
    CHECK(!pRpcServerRegisterAuthInfoA((RPC_CSTR)"local", RPC_C_AUTHN_WINNT, NULL, NULL));
    CHECK(!pRpcMgmtInqServerPrincNameW(NULL, RPC_C_AUTHN_WINNT, &wide) && !wcscmp(wide, L"local"));
    CHECK(!pRpcStringFreeW(&wide));
    invalid = b;
    CHECK(!pRpcBindingFree(&b) && !b);
    CHECK(pRpcBindingInqObject(invalid, (UUID *)(raw + 1)) == RPC_S_INVALID_BINDING);
    CHECK(!memcmp(raw + 1, &id, 16));
    CHECK(!pRpcBindingFree(&a) && !a);
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_identity");
    return 0;
}
