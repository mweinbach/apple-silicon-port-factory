// Local queues and anonymous sections only. No network or named host file.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, name, ...)                                                   \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    BIND(HANDLE, CreateMailslotW, LPCWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES);
    BIND(BOOL, SetMailslotInfo, HANDLE, DWORD);
    BIND(BOOL, GetThreadIOPendingFlag, HANDLE, PBOOL);
    BIND(HANDLE, CreateFileMapping2, HANDLE, LPSECURITY_ATTRIBUTES, ULONG, ULONG, ULONG, ULONG64, LPCWSTR,
         PVOID, ULONG);
    BIND(PVOID, MapViewOfFile3, HANDLE, HANDLE, PVOID, ULONG64, SIZE_T, ULONG, ULONG, PVOID, ULONG);
    BIND(BOOL, GetNamedPipeHandleStateW, HANDLE, LPDWORD, LPDWORD, LPDWORD, LPDWORD, LPWSTR, DWORD);

    const wchar_t *slot = L"\\\\.\\mailslot\\port-file-completion";
    HANDLE in = pCreateMailslotW(slot, 16, MAILSLOT_WAIT_FOREVER, NULL);
    CHECK(in != INVALID_HANDLE_VALUE);
    HANDLE out = CreateFileW(slot, GENERIC_WRITE, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(out != INVALID_HANDLE_VALUE);
    HANDLE port = CreateIoCompletionPort(in, NULL, 0x4422, 1);
    CHECK(port);
    OVERLAPPED a = {0}, b = {0}, *done = NULL;
    char small[2] = {'x', 'x'}, payload[16] = {0};
    DWORD n = 123, count = 0;
    ULONG_PTR key = 0;
    BOOL pending = FALSE;
    CHECK(!ReadFile(in, small, sizeof(small), &n, &a));
    CHECK(GetLastError() == ERROR_IO_PENDING && n == 0);
    CHECK(!ReadFile(in, payload, sizeof(payload), &n, &b));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(pGetThreadIOPendingFlag(GetCurrentThread(), &pending) && pending);
    CHECK(WriteFile(out, "queued", 6, &n, NULL) && n == 6);
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 1000));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && done == &a && key == 0x4422 && !n);
    CHECK(!memcmp(small, "xx", 2));
    CHECK(GetQueuedCompletionStatus(port, &n, &key, &done, 1000));
    CHECK(done == &b && n == 6 && !memcmp(payload, "queued", 6));
    CHECK(pGetThreadIOPendingFlag(GetCurrentThread(), &pending) && !pending);
    CHECK(!ReadFile(in, payload, sizeof(payload), &n, &a));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(CancelIoEx(in, &a));
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 1000));
    CHECK(GetLastError() == ERROR_OPERATION_ABORTED && done == &a && !n);
    CHECK(pSetMailslotInfo(in, 10));
    CHECK(!ReadFile(in, payload, sizeof(payload), &n, &a));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 2000));
    CHECK(GetLastError() == ERROR_SEM_TIMEOUT && done == &a && !n);
    CHECK(CloseHandle(in) && CloseHandle(out) && CloseHandle(port));

    const wchar_t *pipe = L"\\\\.\\pipe\\port-file-messages";
    in = CreateNamedPipeW(pipe, PIPE_ACCESS_DUPLEX, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT,
                          1, 1024, 1024, 50, NULL);
    CHECK(in != INVALID_HANDLE_VALUE);
    out = CreateFileW(pipe, GENERIC_WRITE | GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(out != INVALID_HANDLE_VALUE);
    DWORD mode = 0, total = 0, left = 0;
    CHECK(pGetNamedPipeHandleStateW(in, &mode, &count, NULL, NULL, NULL, 0));
    CHECK(count == 1 && mode == (PIPE_READMODE_MESSAGE | PIPE_NOWAIT));
    CHECK(WriteFile(out, "five!", 5, &n, NULL) && n == 5);
    CHECK(WriteFile(out, "two", 3, &n, NULL) && n == 3);
    CHECK(PeekNamedPipe(in, payload, 2, &n, &total, &left));
    CHECK(n == 2 && total == 8 && left == 3 && !memcmp(payload, "fi", 2));
    CHECK(!ReadFile(in, payload, 3, &n, NULL));
    CHECK(GetLastError() == ERROR_MORE_DATA && n == 3 && !memcmp(payload, "fiv", 3));
    CHECK(ReadFile(in, payload, sizeof(payload), &n, NULL) && n == 2 && !memcmp(payload, "e!", 2));
    CHECK(ReadFile(in, payload, sizeof(payload), &n, NULL) && n == 3 && !memcmp(payload, "two", 3));
    CHECK(WriteFile(out, "", 0, &n, NULL) && !n);
    CHECK(ReadFile(in, payload, sizeof(payload), &n, NULL) && !n);
    CHECK(!ReadFile(in, payload, sizeof(payload), &n, NULL) && GetLastError() == ERROR_NO_DATA);
    CHECK(CloseHandle(in) && CloseHandle(out));

    HANDLE section = pCreateFileMapping2(INVALID_HANDLE_VALUE, NULL, FILE_MAP_READ, PAGE_READWRITE,
                                         SEC_COMMIT, 4090, NULL, NULL, 0);
    CHECK(section);
    CHECK(!MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    unsigned char *view =
        pMapViewOfFile3(section, GetCurrentProcess(), NULL, 0, 4096, 0, PAGE_READONLY, NULL, 0);
    CHECK(view && !((uintptr_t)view & 65535));
    CHECK(view[0] == 0 && view[4095] == 0);
    CHECK(UnmapViewOfFile(view + 127));
    CHECK(CloseHandle(section));
    puts("PASS kernel_file_io");
    return 0;
}
