// Local guest devices only. No host filesystem mutations.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, name, ...)                                                   \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    BIND(BOOL, CheckNameLegalDOS8Dot3W, LPCWSTR, LPSTR, DWORD, PBOOL, PBOOL);
    BIND(BOOL, SetStdHandleEx, DWORD, HANDLE, PHANDLE);
    BIND(HANDLE, CreateFileTransactedW, LPCWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES, DWORD, DWORD, HANDLE,
         HANDLE, PUSHORT, PVOID);
    BIND(HANDLE, CreateMailslotW, LPCWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES);
    BIND(BOOL, GetMailslotInfo, HANDLE, LPDWORD, LPDWORD, LPDWORD, LPDWORD);
    BIND(BOOL, SetMailslotInfo, HANDLE, DWORD);
    BIND(HANDLE, FindFirstVolumeA, LPSTR, DWORD);
    BIND(BOOL, FindNextVolumeA, HANDLE, LPSTR, DWORD);
    BIND(BOOL, FindVolumeClose, HANDLE);
    BIND(BOOL, GetVolumePathNamesForVolumeNameA, LPCSTR, LPSTR, DWORD, PDWORD);
    BIND(BOOL, GetNamedPipeClientProcessId, HANDLE, PULONG);
    BIND(BOOL, GetNamedPipeServerProcessId, HANDLE, PULONG);

    char oem[13];
    memset(oem, '#', sizeof(oem));
    BOOL spaces = TRUE, legal = FALSE;
    CHECK(pCheckNameLegalDOS8Dot3W(L"slot.bin", oem, 8, &spaces, &legal));
    CHECK(legal && !spaces && !memcmp(oem, "SLOT.BIN#", 9));
    CHECK(pCheckNameLegalDOS8Dot3W(L"too-long-name.bin", NULL, 0, NULL, &legal) && !legal);

    HANDLE current = GetStdHandle(STD_ERROR_HANDLE), previous = INVALID_HANDLE_VALUE;
    CHECK(pSetStdHandleEx(STD_ERROR_HANDLE, current, &previous) && current == previous);
    CHECK(!pSetStdHandleEx(0, NULL, &previous) && GetLastError() == ERROR_INVALID_HANDLE);

    HANDLE h = pCreateFileTransactedW(L"NUL", GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL,
                                      (HANDLE)(uintptr_t)3, NULL, NULL);
    CHECK(h == INVALID_HANDLE_VALUE && GetLastError() == 6700);
    h = pCreateFileTransactedW(L"NUL", GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL, NULL,
                               NULL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));

    HANDLE in = pCreateMailslotW(L"\\\\.\\mailslot\\port-file-queue", 8, 0, NULL);
    CHECK(in != INVALID_HANDLE_VALUE);
    HANDLE out = CreateFileA("\\\\.\\MAILSLOT\\Port-File-Queue", GENERIC_WRITE, FILE_SHARE_READ, NULL,
                             OPEN_EXISTING, 0, NULL);
    CHECK(out != INVALID_HANDLE_VALUE);
    CHECK(pSetMailslotInfo(in, 12));
    DWORD n = 0, max = 0, next = 0, queued = 0, timeout = 0;
    CHECK(WriteFile(out, "123", 3, &n, NULL) && n == 3);
    CHECK(WriteFile(out, "45", 2, &n, NULL) && n == 2);
    CHECK(pGetMailslotInfo(in, &max, &next, &queued, &timeout));
    CHECK(max == 8 && next == 3 && queued == 2 && timeout == 12);
    char body[8] = {0};
    CHECK(!ReadFile(in, body, 1, &n, NULL) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(ReadFile(in, body, sizeof(body), &n, NULL) && n == 3 && !memcmp(body, "123", 3));
    CHECK(ReadFile(in, body, sizeof(body), &n, NULL) && n == 2 && !memcmp(body, "45", 2));
    CHECK(pGetMailslotInfo(in, NULL, &next, &queued, NULL));
    CHECK(!queued && next == MAILSLOT_NO_MESSAGE);
    CHECK(CloseHandle(in));
    CHECK(!WriteFile(out, "6", 1, &n, NULL) && GetLastError() == ERROR_BROKEN_PIPE);
    CHECK(CloseHandle(out));

    ULONG pid = 0;
    CHECK(CreatePipe(&in, &out, NULL, 512));
    CHECK(pGetNamedPipeClientProcessId(in, &pid) && pid == GetCurrentProcessId());
    CHECK(pGetNamedPipeServerProcessId(out, &pid) && pid == GetCurrentProcessId());
    CHECK(CloseHandle(in) && CloseHandle(out));

    char volume[64], paths[108];
    h = pFindFirstVolumeA(volume, sizeof(volume));
    CHECK(h != INVALID_HANDLE_VALUE && !strncmp(volume, "\\\\?\\Volume{", 11));
    CHECK(!pGetVolumePathNamesForVolumeNameA(volume, NULL, 0, &n));
    CHECK(GetLastError() == ERROR_MORE_DATA && n >= 5 && n <= sizeof(paths));
    CHECK(pGetVolumePathNamesForVolumeNameA(volume, paths, sizeof(paths), &n));
    CHECK(paths[1] == ':' && paths[2] == '\\' && !paths[n - 1] && !paths[n - 2]);
    CHECK(!pFindNextVolumeA(h, volume, sizeof(volume)) && GetLastError() == ERROR_NO_MORE_FILES);
    CHECK(pFindVolumeClose(h));
    CHECK(!pFindVolumeClose(h) && GetLastError() == ERROR_INVALID_HANDLE);
    puts("PASS kernel_file");
    return 0;
}
