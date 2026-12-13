// An isolated IWineMsiRemote server. No action DLL is loaded or executed.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>

#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)
static __typeof__(&I_RpcGetBuffer) allocate;
static unsigned calls, closes;
static GUID id = {0x5ed04a3c,0x53c6,0x4406,{1,2,3,4,5,6,7,8}};

static DWORD *string_arg(DWORD *cursor, const void *text, DWORD count, DWORD width, DWORD ref) {
    *cursor++ = ref;
    *cursor++ = count;
    *cursor++ = 0;
    *cursor++ = count;
    memcpy(cursor, text, count * width);
    return cursor + ((count * width + 3) / 4);
}

static void __RPC_STUB dispatch(PRPC_MESSAGE message) {
    if (message->DataRepresentation != 0x10) return;
    DWORD data[64] = {0}, *cursor = data;
    if (message->ProcNum == 33 && message->BufferLength == sizeof(id)
        && !memcmp(message->Buffer, &id, sizeof(id))) {
        ++calls;
        if (calls == 1) {
            data[5] = ERROR_INVALID_DATA;
            cursor += 6;
        } else if (calls == 2) {
            data[0] = 0x20000;
            data[1] = 0xffffffff;
            cursor += 5;
        } else {
            static const WCHAR dll[] = L"C:\\Guest\\Action.dll";
            cursor = string_arg(cursor, L"Call", 5, 2, 0x20000);
            *cursor++ = 17;
            cursor = string_arg(cursor, dll, sizeof(dll) / sizeof(*dll), 2, 0x20004);
            cursor = string_arg(cursor, "Run", 4, 1, 0x20008);
            *cursor++ = 0x7edcaf01; // no such package handle in this guest
            *cursor++ = ERROR_SUCCESS;
        }
    } else if (message->ProcNum == 34 && message->BufferLength == 4) {
        DWORD handle;
        memcpy(&handle, message->Buffer, sizeof(handle));
        if (handle != 0x7edcaf01) return;
        ++closes;
        *cursor++ = ERROR_INVALID_HANDLE;
    } else return;
    message->BufferLength = (DWORD)(cursor - data) * 4;
    if (!allocate(message)) memcpy(message->Buffer, data, message->BufferLength);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll"), rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(msi && rpc);
    typedef UINT (__cdecl *custom_action)(DWORD, const GUID *);
    custom_action action = (void *)GetProcAddress(msi, "__wine_msi_call_dll_function");
    CHECK(action);
    GET(RpcServerUseProtseqEpA);
    GET(RpcServerRegisterIf);
    GET(RpcServerUnregisterIf);
    GET(RpcServerListen);
    GET(RpcMgmtStopServerListening);
    GET(RpcMgmtWaitServerListen);
    GET(I_RpcGetBuffer);
    allocate = pI_RpcGetBuffer;
    DWORD pid = GetCurrentProcessId();
    char endpoint[12];
    CHECK(snprintf(endpoint, sizeof(endpoint), "msi%lx", pid) >= 4);
    RPC_DISPATCH_FUNCTION methods[35];
    for (unsigned n = 0; n < 35; ++n) methods[n] = dispatch;
    RPC_DISPATCH_TABLE table = {35, methods, 0};
    RPC_SERVER_INTERFACE spec = {
        .Length = sizeof(spec),
        .InterfaceId = {{0x56d58b64,0x8780,0x4c22,{0xa8,0xbc,0x8b,0x0b,0x29,0xe4,0xa9,0xf8}}, {0,0}},
        .TransferSyntax = {{0x8a885d04,0x1ceb,0x11c9,{0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}}, {2,0}},
        .DispatchTable = &table, .DefaultManagerEpv = (RPC_MGR_EPV *)methods,
    };
    CHECK(!pRpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 2, (RPC_CSTR)endpoint, NULL));
    CHECK(!pRpcServerRegisterIf(&spec, NULL, NULL));
    CHECK(!pRpcServerListen(1, 2, TRUE));
    CHECK(action(pid, &id) == ERROR_INVALID_DATA && calls == 1 && !closes);
    CHECK(action(pid, &id) == RPC_X_BAD_STUB_DATA && calls == 2 && !closes);
    CHECK(action(pid, &id) == ERROR_INVALID_HANDLE && calls == 3 && closes == 1);
    CHECK(!pRpcMgmtStopServerListening(NULL));
    CHECK(!pRpcMgmtWaitServerListen());
    CHECK(!pRpcServerUnregisterIf(&spec, NULL, TRUE));
    CHECK(action(pid, &id) == RPC_S_SERVER_UNAVAILABLE && calls == 3 && closes == 1);
    puts("PASS installer_remote");
    return 0;
}
