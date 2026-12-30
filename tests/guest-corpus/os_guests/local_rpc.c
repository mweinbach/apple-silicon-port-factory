// Exercise the real Windows x64 varargs entry point and the return trip into
// guest code on a server worker. Both processes use independent MIDL metadata.
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>

static RPC_SERVER_INTERFACE iface = {
    .Length = sizeof(RPC_SERVER_INTERFACE),
    .InterfaceId = {{0xb557252c, 0xcdd7, 0x4089, {0xb3,0x27,0x44,0x72,0x3e,0xa5,0x31,0xb4}}, {1,0}},
    .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}}, {2,0}},
};
static MIDL_STUB_DESC stub = { .RpcInterfaceInformation = &iface };
static const unsigned short offsets[] = {0};
// NDR32 /Oif for long add(handle_t, long, long, long, [out] long *).
static const unsigned char format[] = {
    0,0x48, 0,0,0,0, 0,0, 48,0, 0x32,0,0,0, 24,0, 36,0, 0x44,5,
    10,1,0,0,0,0,0,0,0,0,
    0x48,0, 8,0, 8,0, 0x48,0, 16,0, 8,0, 0x48,0, 24,0, 8,0,
    0x50,0x21, 32,0, 8,0, 0x70,0, 40,0, 8,0,
};

static LONG WINAPI add(handle_t binding, LONG a, LONG b, LONG c, LONG *result) {
    if (!binding) return -1;
    *result = a + b + c;
    return 123;
}

static LONG RPC_ENTRY allow(RPC_IF_HANDLE spec, void *binding) {
    UUID object;
    if (spec != &iface || RpcBindingInqObject(binding, &object) != RPC_S_OK)
        return RPC_S_ACCESS_DENIED;
    return RPC_S_OK;
}

// Exercise the public RPC_MESSAGE ABI separately from the local transport.
// Marshal ordinary NDR32 scalars in declaration order and the return value
// after out parameters. Both dispatch functions call the guest manager.
static int dispatch_messages(char *endpoint) {
    RPC_CSTR text = NULL;
    RPC_BINDING_HANDLE binding = NULL;
    CHECK(!RpcStringBindingComposeA(NULL, (RPC_CSTR) "ncalrpc", NULL, (RPC_CSTR)endpoint, NULL, &text));
    CHECK(!RpcBindingFromStringBindingA(text, &binding) && !RpcStringFreeA(&text));
    void(RPC_ENTRY * targets[])(PRPC_MESSAGE) = {NdrServerCall2, NdrServerCallAll};
    _Static_assert(sizeof(RPC_MESSAGE) == 80, "Win64 RPC_MESSAGE");
    for (size_t i = 0; i < 2; ++i) {
        LONG input[] = {12, -4, 9};
        RPC_MESSAGE msg = {.Handle = binding,
                           .DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION,
                           .BufferLength = sizeof(input),
                           .TransferSyntax = &iface.TransferSyntax,
                           .RpcInterfaceInformation = &iface};
        if (i == 0) {
            msg.Buffer = input;
            CHECK(I_RpcFreeBuffer(&msg) == ERROR_INVALID_PARAMETER && msg.Buffer == input);
        } else {
            CHECK(!I_RpcGetBuffer(&msg) && msg.Buffer);
            memcpy(msg.Buffer, input, sizeof(input));
        }
        targets[i](&msg);
        CHECK(msg.Buffer && msg.BufferLength == sizeof(LONG) * 2);
        LONG out[2];
        memcpy(out, msg.Buffer, sizeof(out));
        CHECK(out[0] == 17 && out[1] == 123 && input[0] == 12);
        CHECK(!I_RpcFreeBuffer(&msg) && !msg.Buffer && !msg.BufferLength);
        CHECK(I_RpcFreeBuffer(&msg) == ERROR_INVALID_PARAMETER);
    }
    CHECK(!RpcBindingFree(&binding));
    return 0;
}

static int client(char *endpoint) {
    RPC_CSTR text = NULL;
    RPC_BINDING_HANDLE binding = NULL;
    CHECK(!RpcStringBindingComposeA(NULL, (RPC_CSTR)"ncalrpc", NULL, (RPC_CSTR)endpoint, NULL, &text));
    CHECK(!RpcBindingFromStringBindingA(text, &binding));
    CHECK(!RpcStringFreeA(&text));
    CHECK(!RpcBindingSetAuthInfoExA(binding, NULL, RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
        RPC_C_AUTHN_WINNT, NULL, RPC_C_AUTHZ_NONE, NULL));
    CHECK(!RpcMgmtIsServerListening(binding));
    MIDL_STUBLESS_PROXY_INFO proxy = {
        .pStubDesc = &stub, .ProcFormatString = format, .FormatStringOffset = offsets,
    };
    LONG sum = 0;
    CLIENT_CALL_RETURN ret = NdrClientCall3(&proxy, 0, NULL, binding, 12L, -4L, 9L, &sum);
    CHECK((LONG)ret.Simple == 123 && sum == 17);
    CHECK(!RpcBindingFree(&binding));
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "client")) {
        CHECK(argc == 3);
        return client(argv[2]);
    }
    char endpoint[64];
    snprintf(endpoint, sizeof(endpoint), "corpus-%lu", GetCurrentProcessId());
    SERVER_ROUTINE managers[] = {(SERVER_ROUTINE)add};
    MIDL_SERVER_INFO server = {
        .pStubDesc = &stub, .DispatchTable = managers,
        .ProcString = format, .FmtStringOffset = offsets,
    };
    RPC_DISPATCH_TABLE dispatch = { .DispatchTableCount = 1 };
    iface.DispatchTable = &dispatch;
    iface.InterpreterInfo = &server;
    CHECK(!dispatch_messages(endpoint));
    CHECK(!RpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 4, (RPC_CSTR)endpoint, NULL));
    CHECK(!RpcServerRegisterAuthInfoA(NULL, RPC_C_AUTHN_WINNT, NULL, NULL));
    CHECK(!RpcServerRegisterIf2(&iface, NULL, NULL, RPC_IF_ALLOW_SECURE_ONLY, 4, 1024, allow));
    CHECK(!RpcServerListen(1, 4, TRUE));

    wchar_t exe[MAX_PATH], cmd[512];
    CHECK(GetModuleFileNameW(NULL, exe, MAX_PATH));
    CHECK(swprintf(cmd, 512, L"\"%ls\" client %hs", exe, endpoint) > 0);
    STARTUPINFOW si = {.cb = sizeof(si)};
    PROCESS_INFORMATION pi = {0};
    CHECK(CreateProcessW(exe, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi));
    CHECK(WaitForSingleObject(pi.hProcess, 20000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeProcess(pi.hProcess, &code) && code == 0);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    CHECK(!RpcMgmtStopServerListening(NULL));
    CHECK(!RpcMgmtWaitServerListen());
    CHECK(!RpcServerUnregisterIf(&iface, NULL, TRUE));
    puts("PASS local_rpc");
    return 0;
}
