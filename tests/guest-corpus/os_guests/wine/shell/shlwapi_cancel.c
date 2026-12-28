#undef _WIN32_WINNT
#include "check.h"

typedef HANDLE(WINAPI *SetTimerFn)(HANDLE, WAITORTIMERCALLBACK, void *, DWORD, DWORD, LPCSTR, DWORD);
typedef BOOL(WINAPI *CancelTimerFn)(HANDLE, HANDLE, HANDLE);
typedef struct {
    HANDLE entered, release;
    LONG callbacks;
} Context;
static void CALLBACK blocked(void *ctx, BOOLEAN expired) {
    Context *state = ctx;
    if (expired != TRUE)
        return;
    InterlockedIncrement(&state->callbacks);
    SetEvent(state->entered);
    WaitForSingleObject(state->release, 5000);
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib);
    SetTimerFn start = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(263));
    CancelTimerFn cancel = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(265));
    CHECK(start && cancel && !GetProcAddress(lib, "SHCancelTimerQueueTimer"));
    Context state = {CreateEventW(NULL, TRUE, FALSE, NULL), CreateEventW(NULL, TRUE, FALSE, NULL), 0};
    HANDLE finished = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(state.entered && state.release && finished);

    /* An asynchronous delete cannot signal completion while the guest
     * callback still owns its context. Preserve the event handle width. */
    HANDLE timer = start(NULL, blocked, &state, 0, 0, NULL, 0);
    CHECK(timer && WaitForSingleObject(state.entered, 5000) == WAIT_OBJECT_0);
    CHECK(!cancel((HANDLE)1, timer, finished) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!cancel(NULL, timer, finished) && GetLastError() == ERROR_IO_PENDING);
    CHECK(WaitForSingleObject(finished, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(state.release) && WaitForSingleObject(finished, 5000) == WAIT_OBJECT_0);
    CHECK(state.callbacks == 1);
    CHECK(!cancel(NULL, timer, INVALID_HANDLE_VALUE) && GetLastError() == ERROR_INVALID_HANDLE);

    /* Synchronous deletion disarms a kernel32-created timer too. */
    CHECK(CreateTimerQueueTimer(&timer, NULL, blocked, &state, 60000, 0, 0));
    CHECK(cancel(NULL, timer, INVALID_HANDLE_VALUE));
    CHECK(!ChangeTimerQueueTimer(NULL, timer, 0, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(state.callbacks == 1);
    CHECK(CloseHandle(state.entered) && CloseHandle(state.release) && CloseHandle(finished));
    puts("PASS shlwapi_cancel");
    return 0;
}
