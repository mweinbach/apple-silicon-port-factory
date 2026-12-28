#undef _WIN32_WINNT
#include "check.h"

/* Resolve through the ordinal table. A gate forces both the ordinary and
 * module-pinned work callbacks to finish after the submitting API returns. */
typedef BOOL(WINAPI *ShellWork)(LPTHREAD_START_ROUTINE, void *, LONG, DWORD_PTR, DWORD_PTR *, LPCSTR, DWORD);
typedef HANDLE(WINAPI *ShellTimer)(HANDLE, WAITORTIMERCALLBACK, void *, DWORD, DWORD, LPCSTR, DWORD);
typedef struct {
    HANDLE gate, done;
    DWORD submitter;
    LONG complete;
} Signals;

static DWORD WINAPI work(void *ctx) {
    Signals *signals = ctx;
    if (WaitForSingleObject(signals->gate, 5000) != WAIT_OBJECT_0)
        return 1;
    if (GetCurrentThreadId() != signals->submitter && GetModuleHandleA("shlwapi.dll"))
        InterlockedIncrement(&signals->complete);
    SetEvent(signals->done);
    return 0;
}
static void CALLBACK tick(void *ctx, BOOLEAN expired) {
    Signals *signals = ctx;
    if (expired == TRUE && GetCurrentThreadId() != signals->submitter)
        InterlockedIncrement(&signals->complete);
    SetEvent(signals->done);
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib);
    ShellWork queue = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(260));
    ShellTimer timer = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(263));
    CHECK(queue && timer);
    CHECK(!GetProcAddress(lib, "SHQueueUserWorkItem") && !GetProcAddress(lib, "SHSetTimerQueueTimer"));
    Signals s = {CreateEventW(NULL, TRUE, FALSE, NULL), CreateEventW(NULL, FALSE, FALSE, NULL),
                 GetCurrentThreadId(), 0};
    CHECK(s.gate && s.done);
    DWORD_PTR id = 0x1234567887654321ULL;
    CHECK(!queue(NULL, &s, 0, 0, NULL, NULL, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!queue(work, &s, 0, 1ULL << 40, NULL, NULL, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!queue(work, &s, 0, 0, &id, NULL, 0) && id == 0x1234567887654321ULL);
    CHECK(!queue(work, &s, -1, 0, NULL, NULL, 0) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!queue(work, &s, 0, 0, NULL, NULL, 0x10) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!queue(work, &s, 0, 0, NULL, "", 0) && GetLastError() == ERROR_MOD_NOT_FOUND);
    for (int i = 0; i < 2; ++i) {
        char name[] = "shlwapi.dll";
        CHECK(ResetEvent(s.gate));
        CHECK(queue(work, &s, 0, 0, NULL, i ? name : NULL, i ? 9 : 0));
        memset(name, 0xcc, sizeof(name));
        CHECK(WaitForSingleObject(s.done, 0) == WAIT_TIMEOUT);
        CHECK(SetEvent(s.gate) && WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0);
        CHECK(s.complete == i + 1);
    }

    CHECK(!timer(NULL, NULL, &s, 0, 0, NULL, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!timer((HANDLE)1, tick, &s, 0, 0, NULL, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!timer(NULL, tick, &s, 0, 0, "", 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!timer(NULL, tick, &s, 0, 0, NULL, 0x10) && GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE h = timer(NULL, tick, &s, 60000, 0, NULL, 8);
    CHECK(h && WaitForSingleObject(s.done, 0) == WAIT_TIMEOUT);
    CHECK(ChangeTimerQueueTimer(NULL, h, 0, 15));
    CHECK(WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0);
    CHECK(DeleteTimerQueueTimer(NULL, h, INVALID_HANDLE_VALUE));
    CHECK(s.complete >= 4);
    CHECK(!DeleteTimerQueueTimer(NULL, h, INVALID_HANDLE_VALUE) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(s.gate) && CloseHandle(s.done));
    puts("PASS shlwapi_work");
    return 0;
}
