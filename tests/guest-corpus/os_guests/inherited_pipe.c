// A launcher hands its pipe and a waitable reference to itself to a worker.
// The original client connects only after the launcher has exited.
#include "check.h"
#include <stdlib.h>

#define LAUNCHER_EXIT 0x1234002aUL

static int worker(HANDLE pipe, HANDLE launcher) {
    DWORD code, count;
    CHECK(WaitForSingleObject(launcher, 15000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeProcess(launcher, &code) && code == LAUNCHER_EXIT);
    CHECK(CloseHandle(launcher));
    CHECK(ConnectNamedPipe(pipe, NULL) || GetLastError() == ERROR_PIPE_CONNECTED);
    BYTE request;
    CHECK(ReadFile(pipe, &request, 1, &count, NULL) && count == 1 && request == 7);
    CHECK(WriteFile(pipe, &code, sizeof(code), &count, NULL) && count == sizeof(code));
    CHECK(ReadFile(pipe, &request, 1, &count, NULL) && count == 1 && request == 8);
    CHECK(CloseHandle(pipe));
    return 0;
}

static int launcher(const wchar_t *exe, const char *name) {
    SECURITY_ATTRIBUTES sa = { sizeof(sa), NULL, TRUE };
    HANDLE handles[] = {
        CreateNamedPipeA(name, PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, 1, 4096, 4096, 0, &sa),
        OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, TRUE, GetCurrentProcessId())
    };
    CHECK(handles[0] != INVALID_HANDLE_VALUE && handles[1]);
    SIZE_T size = 0;
    CHECK(!InitializeProcThreadAttributeList(NULL, 1, 0, &size) && size);
    STARTUPINFOEXW si = { .StartupInfo = { .cb = sizeof(si) } };
    si.lpAttributeList = malloc(size);
    CHECK(si.lpAttributeList && InitializeProcThreadAttributeList(si.lpAttributeList, 1, 0, &size));
    CHECK(UpdateProcThreadAttribute(si.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                    handles, sizeof(handles), NULL, NULL));
    wchar_t cmd[512];
    CHECK(swprintf(cmd, 512, L"\"%ls\" worker %llu %llu", exe,
                   (unsigned long long)(uintptr_t)handles[0],
                   (unsigned long long)(uintptr_t)handles[1]) > 0);
    PROCESS_INFORMATION pi = {0};
    CHECK(CreateProcessW(exe, cmd, NULL, NULL, TRUE, EXTENDED_STARTUPINFO_PRESENT,
                         NULL, NULL, &si.StartupInfo, &pi));
    DeleteProcThreadAttributeList(si.lpAttributeList);
    free(si.lpAttributeList);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    CloseHandle(handles[0]);
    CloseHandle(handles[1]);
    ExitProcess(LAUNCHER_EXIT);
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "worker"))
        return worker((HANDLE)(uintptr_t)strtoull(argv[2], NULL, 10),
                      (HANDLE)(uintptr_t)strtoull(argv[3], NULL, 10));
    wchar_t exe[MAX_PATH], cmd[512];
    CHECK(GetModuleFileNameW(NULL, exe, MAX_PATH));
    if (argc == 3 && !strcmp(argv[1], "launcher"))
        return launcher(exe, argv[2]);

    char name[96];
    snprintf(name, sizeof(name), "\\\\.\\pipe\\handoff-%lu", GetCurrentProcessId());
    CHECK(swprintf(cmd, 512, L"\"%ls\" launcher %hs", exe, name) > 0);
    STARTUPINFOW si = { .cb = sizeof(si) };
    PROCESS_INFORMATION pi = {0};
    CHECK(CreateProcessW(exe, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi));
    CHECK(WaitForSingleObject(pi.hProcess, 15000) == WAIT_OBJECT_0);
    DWORD code, count;
    CHECK(GetExitCodeProcess(pi.hProcess, &code) && code == LAUNCHER_EXIT);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);

    wchar_t wide_name[96];
    CHECK(MultiByteToWideChar(CP_UTF8, 0, name, -1, wide_name, 96));
    CHECK(WaitNamedPipeW(wide_name, 5000));
    HANDLE pipe = CreateFileA(name, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(pipe != INVALID_HANDLE_VALUE);
    BYTE request = 7;
    CHECK(WriteFile(pipe, &request, 1, &count, NULL) && count == 1);
    code = 0;
    CHECK(ReadFile(pipe, &code, sizeof(code), &count, NULL) && count == sizeof(code));
    CHECK(code == LAUNCHER_EXIT);
    request = 8;
    CHECK(WriteFile(pipe, &request, 1, &count, NULL) && count == 1);
    CHECK(CloseHandle(pipe));
    puts("PASS inherited_pipe");
    return 0;
}
