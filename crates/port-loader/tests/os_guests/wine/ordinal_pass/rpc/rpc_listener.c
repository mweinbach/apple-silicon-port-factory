// Host-independent listener lifetime and guest authorization callbacks.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)
static RPC_STATUS (WINAPI *state)(RPC_BINDING_HANDLE);
static unsigned checks;
static int WINAPI allow(RPC_BINDING_HANDLE client, ULONG operation, RPC_STATUS *status) {
    ++checks;
    *status = RPC_S_ACCESS_DENIED;
    if (!client || state(NULL) || operation != RPC_C_MGMT_STOP_SERVER_LISTEN) return FALSE;
    *status = RPC_S_OK;
    return TRUE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcServerUseProtseqEpExA);
    GET(RpcServerUseProtseqW);
    GET(RpcServerUseProtseqEpW);
    GET(RpcServerInqBindings);
    GET(RpcBindingVectorFree);
    GET(RpcMgmtStopServerListening);
    GET(RpcMgmtSetAuthorizationFn);
    GET(RpcMgmtIsServerListening);
    GET(RpcServerListen);
    GET(RpcMgmtWaitServerListen);
    GET(RpcMgmtInqStats);
    GET(RpcMgmtStatsVectorFree);
    GET(RpcMgmtInqIfIds);
    GET(RpcMgmtEnableIdleCleanup);
    state = pRpcMgmtIsServerListening;
    RPC_POLICY policy = {.Length = 8};
    CHECK(pRpcMgmtWaitServerListen() == RPC_S_NOT_LISTENING);
    CHECK(pRpcServerListen(1, 10, TRUE) == RPC_S_NO_PROTSEQS_REGISTERED);
    CHECK(pRpcServerUseProtseqW(L"ncacn_ip_tcp", 10, NULL) == RPC_S_PROTSEQ_NOT_SUPPORTED);
    CHECK(pRpcServerUseProtseqEpExA((RPC_CSTR)"ncalrpc", 10, (RPC_CSTR)"local", NULL, &policy)
          == RPC_S_INVALID_ARG);
    policy.Length = sizeof(policy);
    CHECK(!pRpcServerUseProtseqEpExA((RPC_CSTR)"ncalrpc", 10, (RPC_CSTR)"local", NULL, &policy));
    CHECK(!pRpcServerUseProtseqEpW(L"ncalrpc", 10, L"local", NULL));
    RPC_BINDING_VECTOR *bindings;
    CHECK(!pRpcServerInqBindings(&bindings) && bindings && bindings->Count == 1);
    RPC_BINDING_HANDLE client = bindings->BindingH[0];
    CHECK(state(NULL) == RPC_S_NOT_LISTENING);
    CHECK(!pRpcServerListen(1, 10, TRUE));
    CHECK(pRpcServerListen(1, 10, TRUE) == RPC_S_ALREADY_LISTENING);
    CHECK(!state(NULL) && !state(client));
    RPC_IF_ID_VECTOR *ids = (void *)1;
    CHECK(pRpcMgmtInqIfIds(NULL, &ids) == RPC_S_NO_INTERFACES && !ids);
    RPC_STATS_VECTOR *stats = NULL;
    CHECK(!pRpcMgmtInqStats(NULL, &stats) && stats && stats->Count == 4);
    CHECK(!pRpcMgmtStatsVectorFree(&stats) && !stats);
    CHECK(pRpcMgmtStopServerListening(client) == RPC_S_ACCESS_DENIED);
    CHECK(!pRpcMgmtSetAuthorizationFn(allow));
    CHECK(!pRpcMgmtStopServerListening(client) && checks == 1);
    CHECK(!pRpcMgmtSetAuthorizationFn(NULL));
    CHECK(!pRpcMgmtStopServerListening(NULL));
    CHECK(!pRpcMgmtWaitServerListen());
    CHECK(pRpcMgmtWaitServerListen() == RPC_S_NOT_LISTENING);
    CHECK(!pRpcBindingVectorFree(&bindings) && !bindings);
    CHECK(state(client) == RPC_S_INVALID_BINDING);
    CHECK(!pRpcMgmtEnableIdleCleanup());
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_listener");
    return 0;
}
