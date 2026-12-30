// Check the two local IPC paths together while the launcher is still alive.
// A process handle may be inheritable without appearing in the export list.
#include "check.h"
#include <rpc.h>
#include <stdlib.h>

static int inquiries;

static int RPC_ENTRY deny_management(RPC_BINDING_HANDLE caller, ULONG op, RPC_STATUS *status) {
    UUID object;
    if (caller && op == RPC_C_MGMT_IS_SERVER_LISTEN && !RpcBindingInqObject(caller, &object))
        ++inquiries;
    *status = RPC_S_ACCESS_DENIED;
    return 0;
}

static int client(char **argv) {
    HANDLE wait = (HANDLE)(uintptr_t)strtoull(argv[2], NULL, 10);
    HANDLE query = (HANDLE)(uintptr_t)strtoull(argv[3], NULL, 10);
    HANDLE omitted = (HANDLE)(uintptr_t)strtoull(argv[4], NULL, 10);
    DWORD code;
    CHECK(WaitForSingleObject(wait, 0) == WAIT_TIMEOUT);
    CHECK(!GetExitCodeProcess(wait, &code) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(GetExitCodeProcess(query, &code) && code == STILL_ACTIVE);
    CHECK(WaitForSingleObject(query, 0) == WAIT_FAILED && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!GetExitCodeProcess(omitted, &code) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(wait) && CloseHandle(query));

    RPC_CSTR text = NULL;
    RPC_BINDING_HANDLE binding = NULL;
    CHECK(!RpcStringBindingComposeA(NULL, (RPC_CSTR)"ncalrpc", NULL, (RPC_CSTR)argv[5], NULL, &text));
    CHECK(!RpcBindingFromStringBindingA(text, &binding));
    CHECK(!RpcStringFreeA(&text));
    CHECK(RpcMgmtIsServerListening(binding) == RPC_S_ACCESS_DENIED);
    CHECK(!RpcBindingFree(&binding));
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 6 && !strcmp(argv[1], "probe"))
        return client(argv);
    DWORD pid = GetCurrentProcessId();
    char ep[64];
    snprintf(ep, sizeof(ep), "inquiry-%lu", pid);
    CHECK(!RpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 4, (RPC_CSTR)ep, NULL));
    CHECK(!RpcMgmtSetAuthorizationFn(deny_management));
    for (int i = 0; i < 3; ++i) {
        CHECK(!RpcServerListen(1, 4, TRUE));
        CHECK(!RpcMgmtStopServerListening(NULL));
        CHECK(!RpcMgmtWaitServerListen());
    }
    CHECK(!RpcServerListen(1, 4, TRUE));

    HANDLE list[] = {
        OpenProcess(SYNCHRONIZE, TRUE, pid),
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, TRUE, pid)
    };
    HANDLE omitted = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, TRUE, pid);
    CHECK(list[0] && list[1] && omitted && omitted != list[0] && omitted != list[1]);
    SIZE_T size = 0;
    CHECK(!InitializeProcThreadAttributeList(NULL, 1, 0, &size) && size);
    STARTUPINFOEXW si = {.StartupInfo = {.cb = sizeof(si)}};
    si.lpAttributeList = malloc(size);
    CHECK(si.lpAttributeList && InitializeProcThreadAttributeList(si.lpAttributeList, 1, 0, &size));
    CHECK(UpdateProcThreadAttribute(si.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                    list, sizeof(list), NULL, NULL));
    wchar_t exe[MAX_PATH], cmd[512];
    CHECK(GetModuleFileNameW(NULL, exe, MAX_PATH));
    CHECK(swprintf(cmd, 512, L"\"%ls\" probe %llu %llu %llu %hs", exe,
                   (unsigned long long)(uintptr_t)list[0], (unsigned long long)(uintptr_t)list[1],
                   (unsigned long long)(uintptr_t)omitted, ep) > 0);
    PROCESS_INFORMATION pi = {0};
    CHECK(CreateProcessW(exe, cmd, NULL, NULL, TRUE, EXTENDED_STARTUPINFO_PRESENT,
                         NULL, NULL, &si.StartupInfo, &pi));
    DeleteProcThreadAttributeList(si.lpAttributeList);
    free(si.lpAttributeList);
    CHECK(CloseHandle(omitted) && CloseHandle(list[1]) && CloseHandle(list[0]));
    DWORD code;
    CHECK(WaitForSingleObject(pi.hProcess, 15000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeProcess(pi.hProcess, &code) && code == 0);
    CHECK(CloseHandle(pi.hThread) && CloseHandle(pi.hProcess));
    CHECK(!RpcMgmtStopServerListening(NULL));
    CHECK(!RpcMgmtWaitServerListen());
    CHECK(inquiries == 1);
    puts("PASS ipc_controls");
    return 0;
}
