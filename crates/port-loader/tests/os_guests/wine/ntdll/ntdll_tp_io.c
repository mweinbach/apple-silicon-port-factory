// Run only in the temporary, isolated guest drive. This test uses its own
// regular file and never attaches a threadpool binding to external handles.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#define BIND(symbol, result, ...)                                              \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(nt, #symbol); \
    CHECK(symbol != NULL)
typedef struct {
    LONG status;
    ULONG_PTR bytes;
} native_status;
typedef void(WINAPI *native_io_cb)(void *, void *, void *, native_status *, void *);
typedef void(WINAPI *native_work_cb)(void *, void *, void *);
_Static_assert(sizeof(native_status) == 16 && offsetof(native_status, bytes) == 8, "Win64 IO_STATUS_BLOCK");
static void(WINAPI *signal_return)(void *, HANDLE);
struct packet {
    HANDLE done, entered, release;
    void *volatile object, *volatile value, *volatile iosb;
    volatile LONG status;
    volatile ULONG_PTR bytes;
    volatile DWORD calls;
};
static void WINAPI record(void *instance, void *ctx, void *value, native_status *result, void *object) {
    struct packet *p = ctx;
    if (!instance || !p || !result || !object)
        return;
    p->object = object;
    p->value = value;
    p->iosb = result;
    p->status = result->status;
    p->bytes = result->bytes;
    ++p->calls;
    signal_return(instance, p->done);
}
static void WINAPI block(void *instance, void *ctx, void *object) {
    struct packet *p = ctx;
    if (instance && object) {
        SetEvent(p->entered);
        WaitForSingleObject(p->release, 5000);
    }
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(TpAllocIoCompletion, LONG, void **, HANDLE, native_io_cb, void *, void *);
    BIND(TpStartAsyncIoOperation, void, void *);
    BIND(TpCancelAsyncIoOperation, void, void *);
    BIND(TpWaitForIoCompletion, void, void *, BOOL);
    BIND(TpReleaseIoCompletion, void, void *);
    BIND(TpAllocPool, LONG, void **, void *);
    BIND(TpReleasePool, void, void *);
    BIND(TpSetPoolMaxThreads, void, void *, DWORD);
    BIND(TpAllocWork, LONG, void **, native_work_cb, void *, void *);
    BIND(TpPostWork, void, void *);
    BIND(TpWaitForWork, void, void *, BOOL);
    BIND(TpReleaseWork, void, void *);
    BIND(NtWriteFileGather, LONG, HANDLE, HANDLE, void *, void *, native_status *, ULONGLONG *, DWORD,
         LONGLONG *, DWORD *);
    BIND(NtReadFileScatter, LONG, HANDLE, HANDLE, void *, void *, native_status *, ULONGLONG *, DWORD,
         LONGLONG *, DWORD *);
    signal_return = (void *)GetProcAddress(nt, "TpCallbackSetEventOnCompletion");
    CHECK(signal_return);
    WCHAR dir[MAX_PATH], name[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"tio", 0, name));
    HANDLE sync = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 7, NULL, OPEN_EXISTING, 0, NULL);
    HANDLE file = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 7, NULL, OPEN_EXISTING,
                              FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED, NULL);
    CHECK(sync != INVALID_HANDLE_VALUE && file != INVALID_HANDLE_VALUE);
    BYTE *page = VirtualAlloc(NULL, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(page && !((ULONG_PTR)page & 4095));
    struct packet p = {0};
    p.done = CreateEventW(NULL, FALSE, FALSE, NULL);
    p.entered = CreateEventW(NULL, FALSE, FALSE, NULL);
    p.release = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(p.done && p.entered && p.release);
    void *pool = NULL, *io = NULL;
    CHECK(!TpAllocPool(&pool, NULL) && pool);
    TpSetPoolMaxThreads(pool, 1);
    BYTE raw[65] = {0}, out[10] = {0};
    raw[1] = 1;
    memcpy(raw + 9, &pool, 8);
    void *env = raw + 1;
    out[0] = 0x31;
    out[9] = 0x32;
    SetLastError(0x8211);
    CHECK(TpAllocIoCompletion(&io, NULL, record, &p, env) == (LONG)0xc0000008);
    CHECK(TpAllocIoCompletion(&io, sync, record, &p, env) == (LONG)0xc000000d);
    CHECK(TpAllocIoCompletion(&io, p.done, record, &p, env) == (LONG)0xc0000024);
    CHECK(TpAllocIoCompletion(&io, file, NULL, &p, env) == (LONG)0xc000000d);
    CHECK(TpAllocIoCompletion(&io, file, (native_io_cb)(ULONG_PTR)1, &p, env) == (LONG)0xc000000d);
    CHECK(!io && GetLastError() == 0x8211);
    CHECK(!TpAllocIoCompletion((void **)(out + 1), file, record, &p, env));
    memcpy(&io, out + 1, 8);
    CHECK(io && out[0] == 0x31 && out[9] == 0x32);
    void *another = NULL;
    CHECK(TpAllocIoCompletion(&another, file, record, &p, env) == (LONG)0xc000000d && !another);
    CHECK(GetLastError() == 0x8211);
    native_status status = {0};
    ULONGLONG segment = (ULONG_PTR)page;
    void *cookie = (void *)0x4bad5678a0de1234ULL;
    LONGLONG offset = 0;
    TpStartAsyncIoOperation(io);
    CHECK(NtWriteFileGather(file, NULL, NULL, cookie, &status, &segment, 512, &offset, NULL) ==
          (LONG)0xc000000d);
    TpCancelAsyncIoOperation(io);
    TpWaitForIoCompletion(io, FALSE);
    CHECK(!p.calls);
    TpStartAsyncIoOperation(io);
    TpWaitForIoCompletion(io, TRUE);
    TpStartAsyncIoOperation(io);
    CHECK(NtReadFileScatter(file, NULL, NULL, cookie, &status, &segment, 4096, &offset, NULL) == 0x103);
    CHECK(WaitForSingleObject(p.done, 5000) == WAIT_OBJECT_0);
    TpWaitForIoCompletion(io, FALSE);
    CHECK(p.calls == 1 && p.object == io && p.value == cookie && p.iosb != &status);
    CHECK(status.status == (LONG)0xc0000011 && p.status == status.status && !status.bytes && !p.bytes);
    memset(page, 0x53, 4096);
    TpStartAsyncIoOperation(io);
    CHECK(!NtWriteFileGather(file, NULL, NULL, cookie, &status, &segment, 4096, &offset, NULL));
    CHECK(WaitForSingleObject(p.done, 5000) == WAIT_OBJECT_0);
    TpWaitForIoCompletion(io, FALSE);
    CHECK(p.calls == 2 && !p.status && p.bytes == 4096 && p.object == io && p.value == cookie);
    OVERLAPPED ov = {0};
    memset(page, 0, 4096);
    StartThreadpoolIo((PTP_IO)io);
    CHECK(ReadFile(file, page, 4096, NULL, &ov));
    CHECK(WaitForSingleObject(p.done, 5000) == WAIT_OBJECT_0);
    TpWaitForIoCompletion(io, FALSE);
    CHECK(p.calls == 3 && !p.status && p.bytes == 4096 && p.object == io && p.value == &ov);
    CHECK(ov.InternalHigh == 4096 && page[0] == 0x53 && page[4095] == 0x53);
    void *held = NULL;
    CHECK(!TpAllocWork(&held, block, &p, env));
    TpPostWork(held);
    CHECK(WaitForSingleObject(p.entered, 5000) == WAIT_OBJECT_0);
    memset(page, 0, 4096);
    TpStartAsyncIoOperation(io);
    CHECK(NtReadFileScatter(file, NULL, NULL, cookie, &status, &segment, 512, &offset, NULL) == 0x103);
    TpWaitForIoCompletion(io, TRUE);
    CHECK(SetEvent(p.release));
    TpWaitForWork(held, FALSE);
    TpReleaseWork(held);
    CHECK(p.calls == 3 && !status.status && status.bytes == 512);
    CHECK(page[511] == 0x53 && !page[512]);
    TpReleaseIoCompletion(io);
    CHECK(NtReadFileScatter(file, NULL, NULL, cookie, &status, &segment, 512, &offset, NULL) == 0x103);
    CHECK(WaitForSingleObject(p.done, 0) == WAIT_TIMEOUT && p.calls == 3);
    TpReleasePool(pool);
    CHECK(CloseHandle(file) && CloseHandle(sync) && DeleteFileW(name));
    CHECK(CloseHandle(p.done) && CloseHandle(p.entered) && CloseHandle(p.release));
    CHECK(VirtualFree(page, 0, MEM_RELEASE));
    puts("PASS ntdll_tp_io");
    return 0;
}
