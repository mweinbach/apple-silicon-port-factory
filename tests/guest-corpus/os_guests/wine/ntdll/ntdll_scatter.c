// Run only with an isolated temporary guest drive. All file writes are to
// the private file created by GetTempFileNameW in that guest's temp dir.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(symbol, result, ...)                                              \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(nt, #symbol); \
    CHECK(symbol != NULL)
typedef struct {
    USHORT len, max;
    WCHAR *buf;
} nt_string;
typedef struct {
    ULONG size;
    HANDLE root;
    nt_string *name;
    ULONG attrs;
    void *sd, *sq;
} nt_object;
typedef void(WINAPI *io_callback)(DWORD, DWORD, void *);
static HANDLE notified;
static volatile DWORD call_error, call_bytes;
static void *volatile call_context;
static void WINAPI on_completion(DWORD error, DWORD bytes, void *context) {
    call_error = error;
    call_bytes = bytes;
    call_context = context;
    SetEvent(notified);
}
static int result_is(BYTE block[18], LONG status, ULONG_PTR transferred) {
    LONG actual;
    ULONG_PTR bytes;
    memcpy(&actual, block + 1, 4);
    memcpy(&bytes, block + 9, sizeof(bytes));
    return actual == status && bytes == transferred && block[0] == 0x6d && block[17] == 0x6d &&
           !memcmp(block + 5, "\155\155\155\155", 4);
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt && sizeof(nt_string) == 16 && sizeof(nt_object) == 48);
    BIND(NtCreateFile, LONG, HANDLE *, DWORD, nt_object *, BYTE *, LONGLONG *, DWORD, DWORD, DWORD, DWORD,
         void *, DWORD);
    BIND(NtOpenFile, LONG, HANDLE *, DWORD, nt_object *, BYTE *, DWORD, DWORD);
    BIND(NtWriteFileGather, LONG, HANDLE, HANDLE, void *, void *, BYTE *, ULONGLONG *, DWORD, LONGLONG *,
         DWORD *);
    BIND(NtReadFileScatter, LONG, HANDLE, HANDLE, void *, void *, BYTE *, ULONGLONG *, DWORD, LONGLONG *,
         DWORD *);
    BIND(RtlSetIoCompletionCallback, LONG, HANDLE, io_callback, DWORD);

    WCHAR temp[MAX_PATH], name[MAX_PATH + 4] = L"\\??\\";
    DWORD cap = GetTempPathW(MAX_PATH, temp);
    CHECK(cap && cap < MAX_PATH);
    CHECK(GetTempFileNameW(temp, L"nsg", 0, name + 4));
    SIZE_T count = 0;
    while (name[count])
        ++count;
    nt_string us = {2 * count, 2 * (count + 1), name};
    nt_object oa = {sizeof(oa), NULL, &us, 0x40, NULL, NULL};
    BYTE block[18], raw[18], pos[9];
    BYTE *io = block + 1;
    memset(block, 0x6d, sizeof(block));
    HANDLE file = NULL;
    CHECK(!NtCreateFile(&file, 0xc0100000, &oa, io, NULL, 0x80, 7, 1, 0x48, NULL, 0));
    CHECK(file && file != INVALID_HANDLE_VALUE);
    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
    ULONG_PTR key = 0x1370aabbcdef0123ULL;
    HANDLE port = CreateIoCompletionPort(file, NULL, key, 1);
    CHECK(event && port);
    BYTE *pages = VirtualAlloc(NULL, 8192, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages && !((ULONG_PTR)pages & 4095));
    memset(pages, 0x35, 4096);
    memset(pages + 4096, 0x91, 4096);
    ULONGLONG addresses[2] = {(ULONG_PTR)pages + 4096, (ULONG_PTR)pages + 1};
    ULONGLONG *segments = (ULONGLONG *)(raw + 1);
    memcpy(segments, addresses, sizeof(addresses));
    LONGLONG base = 512;
    LONGLONG *offset = (LONGLONG *)(pos + 1);
    memcpy(offset, &base, 8);
    DWORD cookie = 0x6432abe3, lock_key = 0;
    memset(block, 0x6d, sizeof(block));
    CHECK(NtWriteFileGather(file, event, NULL, &cookie, io, segments, 8192, offset, NULL) ==
          (LONG)0xc000000d);
    CHECK(NtWriteFileGather(file, event, NULL, &cookie, io, segments, 512, offset, NULL) == (LONG)0xc000000d);
    CHECK(NtReadFileScatter(file, event, NULL, &cookie, io, segments, 513, offset, NULL) == (LONG)0xc000000d);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    for (size_t i = 0; i < sizeof(block); ++i)
        CHECK(block[i] == 0x6d);
    addresses[1]--;
    memcpy(segments, addresses, sizeof(addresses));
    CHECK(!NtWriteFileGather(file, event, NULL, &cookie, io, segments, 8192, offset, &lock_key));
    CHECK(result_is(block, 0, 8192));
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0 && ResetEvent(event));
    DWORD bytes = 0;
    ULONG_PTR got_key = 0;
    OVERLAPPED *ov = NULL;
    CHECK(GetQueuedCompletionStatus(port, &bytes, &got_key, &ov, 0));
    CHECK(bytes == 8192 && got_key == key && (void *)ov == &cookie);
    CHECK(SetFileCompletionNotificationModes(file, 1));
    addresses[0] = (ULONG_PTR)pages;
    addresses[1] = (ULONG_PTR)pages + 4096;
    memcpy(segments, addresses, sizeof(addresses));
    memset(pages, 0x42, 8192);
    CHECK(NtReadFileScatter(file, event, NULL, &cookie, io, segments, 4608, offset, &lock_key) == 0x103);
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0 && ResetEvent(event));
    CHECK(result_is(block, 0, 4608));
    CHECK(GetQueuedCompletionStatus(port, &bytes, &got_key, &ov, 0));
    CHECK(bytes == 4608 && got_key == key && (void *)ov == &cookie);
    for (int i = 0; i < 8192; ++i)
        CHECK(pages[i] == (i < 4096 ? 0x91 : i < 4608 ? 0x35 : 0x42));
    CHECK(CloseHandle(port) && CloseHandle(file));

    CHECK(!NtOpenFile(&file, 0xc0100000, &oa, io, 7, 0x48));
    notified = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(notified);
    SetLastError(0xcafe);
    CHECK(RtlSetIoCompletionCallback(event, on_completion, 0) == (LONG)0xc0000024);
    CHECK(RtlSetIoCompletionCallback(file, (io_callback)(ULONG_PTR)1, 0) == (LONG)0xc000000d);
    CHECK(GetLastError() == 0xcafe);
    CHECK(!RtlSetIoCompletionCallback(file, on_completion, 0));
    CHECK(RtlSetIoCompletionCallback(file, on_completion, 0) == (LONG)0xc000000d);
    base = 8704;
    memcpy(offset, &base, 8);
    CHECK(NtReadFileScatter(file, event, NULL, &cookie, io, segments, 512, offset, NULL) == 0x103);
    CHECK(WaitForSingleObject(notified, 5000) == WAIT_OBJECT_0);
    CHECK(result_is(block, (LONG)0xc0000011, 0));
    CHECK(call_error == ERROR_HANDLE_EOF && !call_bytes && call_context == &cookie);
    CHECK(!NtWriteFileGather(file, event, NULL, &cookie, io, segments, 4096, offset, NULL));
    CHECK(WaitForSingleObject(notified, 5000) == WAIT_OBJECT_0);
    CHECK(result_is(block, 0, 4096));
    CHECK(!call_error && call_bytes == 4096 && call_context == &cookie);
    CHECK(cookie == 0x6432abe3 && !lock_key);
    CHECK(CloseHandle(file) && CloseHandle(event) && CloseHandle(notified));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(DeleteFileW(name + 4));
    puts("PASS ntdll_scatter");
    return 0;
}
