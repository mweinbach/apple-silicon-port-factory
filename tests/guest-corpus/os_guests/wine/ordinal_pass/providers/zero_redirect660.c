// Win11 DWM kernel startup/shutdown and redirection-start event on win32u.dll.
#include "check.h"

typedef LONG (WINAPI *Connect)(BOOL, HANDLE, HANDLE *);
typedef BOOL (WINAPI *DwmCall)(void);

typedef struct {
    DwmCall wait;
    HANDLE entered;
    HANDLE finished;
    HANDLE thread;
    DWORD sentinel;
    DWORD after_err;
    BOOL ok;
} Waiter;

static DWORD WINAPI wait_worker(LPVOID arg) {
    Waiter *w = (Waiter *)arg;
    SetEvent(w->entered);
    SetLastError(w->sentinel);
    w->ok = w->wait();
    w->after_err = GetLastError();
    SetEvent(w->finished);
    return 0;
}

static int init_waiter(Waiter *w, DwmCall wait_fn) {
    memset(w, 0, sizeof(*w));
    w->wait = wait_fn;
    w->entered = CreateEventW(NULL, TRUE, FALSE, NULL);
    w->finished = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(w->entered && w->finished);
    return 0;
}

static int start_waiter(Waiter *w, DWORD sentinel) {
    CHECK(ResetEvent(w->entered) && ResetEvent(w->finished));
    w->sentinel = sentinel;
    w->after_err = 0;
    w->ok = FALSE;
    w->thread = CreateThread(NULL, 0, wait_worker, w, 0, NULL);
    CHECK(w->thread != NULL);
    CHECK(WaitForSingleObject(w->entered, 5000) == WAIT_OBJECT_0);
    return 0;
}

static int check_blocked(const Waiter *w, DWORD ms) {
    CHECK(WaitForSingleObject(w->finished, ms) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(w->thread, 0) == WAIT_TIMEOUT);
    return 0;
}

static int join_waiter(Waiter *w) {
    DWORD code = 1;
    CHECK(WaitForSingleObject(w->finished, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(w->thread, 5000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(w->thread, &code) && code == 0);
    CHECK(CloseHandle(w->thread));
    w->thread = NULL;
    CHECK(w->ok == TRUE && w->after_err == w->sentinel);
    return 0;
}

static int free_waiter(Waiter *w) {
    CHECK(CloseHandle(w->entered) && CloseHandle(w->finished));
    w->entered = NULL;
    w->finished = NULL;
    return 0;
}

int main(void) {
    HMODULE u = LoadLibraryW(L"win32u.dll");
    CHECK(u);
    Connect connect_peer = (Connect)(void *)GetProcAddress(u, "NtDCompositionCreateConnection");
    DwmCall startup = (DwmCall)(void *)GetProcAddress(u, "NtUserDwmKernelStartup");
    DwmCall shutdown = (DwmCall)(void *)GetProcAddress(u, "NtUserDwmKernelShutdown");
    DwmCall signal = (DwmCall)(void *)GetProcAddress(u, "NtUserSignalRedirectionStartComplete");
    DwmCall wait = (DwmCall)(void *)GetProcAddress(u, "NtUserWaitForRedirectionStartComplete");
    CHECK(connect_peer && startup && shutdown && signal && wait);

    Waiter w0, w1;
    CHECK(init_waiter(&w0, wait) == 0 && init_waiter(&w1, wait) == 0);

    // 1. Without a live compositor connection: startup/shutdown deny with 5;
    //    signal returns FALSE and wait returns TRUE immediately, preserving LastError.
    SetLastError(0x11110660u);
    CHECK(!startup() && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0x11120660u);
    CHECK(!shutdown() && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0x11130660u);
    CHECK(!signal() && GetLastError() == 0x11130660u);
    SetLastError(0x11140660u);
    CHECK(wait() && GetLastError() == 0x11140660u);

    // 2. Live connection created, before startup: signal still needs started peer,
    //    wait without event returns TRUE immediately, shutdown succeeds idempotently.
    HANDLE conn = NULL;
    CHECK(connect_peer(1, NULL, &conn) == 0 && conn != NULL);
    SetLastError(0x22210660u);
    CHECK(!signal() && GetLastError() == 0x22210660u);
    SetLastError(0x22220660u);
    CHECK(wait() && GetLastError() == 0x22220660u);
    CHECK(shutdown());

    // 3. Idempotent startup creates a manual-reset unsignaled event. Two real
    //    blocked waiters stay parked across a repeated startup and both wake on signal.
    CHECK(startup());
    CHECK(startup());
    CHECK(start_waiter(&w0, 0x33310660u) == 0);
    CHECK(start_waiter(&w1, 0x33320660u) == 0);
    CHECK(check_blocked(&w0, 40) == 0 && check_blocked(&w1, 0) == 0);
    CHECK(startup());
    CHECK(check_blocked(&w0, 20) == 0 && check_blocked(&w1, 0) == 0);

    SetLastError(0x33330660u);
    CHECK(signal() && GetLastError() == 0x33330660u);
    CHECK(join_waiter(&w0) == 0 && join_waiter(&w1) == 0);

    // Manual-reset stays signaled; repeated signals and idempotent startup preserve state.
    SetLastError(0x33340660u);
    CHECK(wait() && GetLastError() == 0x33340660u);
    CHECK(wait() && GetLastError() == 0x33340660u);
    SetLastError(0x33350660u);
    CHECK(signal() && GetLastError() == 0x33350660u);
    CHECK(signal() && GetLastError() == 0x33350660u);
    CHECK(startup());
    SetLastError(0x33360660u);
    CHECK(wait() && GetLastError() == 0x33360660u);

    // 4. Shutdown retires the event, fresh restart on same connection creates a new
    //    unsignaled event, and shutdown wakes all blocked waiters.
    CHECK(shutdown());
    SetLastError(0x44410660u);
    CHECK(!signal() && GetLastError() == 0x44410660u);
    SetLastError(0x44420660u);
    CHECK(wait() && GetLastError() == 0x44420660u);
    CHECK(shutdown());

    CHECK(startup());
    CHECK(start_waiter(&w0, 0x44430660u) == 0);
    CHECK(start_waiter(&w1, 0x44440660u) == 0);
    CHECK(check_blocked(&w0, 40) == 0 && check_blocked(&w1, 0) == 0);
    CHECK(shutdown());
    CHECK(join_waiter(&w0) == 0 && join_waiter(&w1) == 0);

    SetLastError(0x44450660u);
    CHECK(!signal() && GetLastError() == 0x44450660u);
    SetLastError(0x44460660u);
    CHECK(wait() && GetLastError() == 0x44460660u);

    // 5. Duplicate connection handle keeps the started peer live; closing the final
    //    handle retires the event, wakes blocked waiters, and denies startup/shutdown.
    CHECK(startup());
    HANDLE alias = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), conn, GetCurrentProcess(), &alias, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    CHECK(alias != NULL);
    CHECK(start_waiter(&w0, 0x55510660u) == 0);
    CHECK(start_waiter(&w1, 0x55520660u) == 0);
    CHECK(check_blocked(&w0, 40) == 0 && check_blocked(&w1, 0) == 0);

    CHECK(CloseHandle(conn));
    conn = alias;
    CHECK(check_blocked(&w0, 30) == 0 && check_blocked(&w1, 0) == 0);

    CHECK(CloseHandle(conn));
    conn = NULL;
    CHECK(join_waiter(&w0) == 0 && join_waiter(&w1) == 0);

    SetLastError(0x55530660u);
    CHECK(!startup() && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0x55540660u);
    CHECK(!shutdown() && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0x55550660u);
    CHECK(!signal() && GetLastError() == 0x55550660u);
    SetLastError(0x55560660u);
    CHECK(wait() && GetLastError() == 0x55560660u);

    // 6. Fresh restart on a new compositor connection works cleanly end-to-end.
    CHECK(connect_peer(1, NULL, &conn) == 0 && conn != NULL);
    SetLastError(0x66610660u);
    CHECK(!signal() && GetLastError() == 0x66610660u);
    SetLastError(0x66620660u);
    CHECK(wait() && GetLastError() == 0x66620660u);

    CHECK(startup());
    CHECK(start_waiter(&w0, 0x66630660u) == 0);
    CHECK(check_blocked(&w0, 40) == 0);
    SetLastError(0x66640660u);
    CHECK(signal() && GetLastError() == 0x66640660u);
    CHECK(join_waiter(&w0) == 0);
    SetLastError(0x66650660u);
    CHECK(wait() && GetLastError() == 0x66650660u);

    CHECK(shutdown());
    CHECK(CloseHandle(conn));
    CHECK(free_waiter(&w0) == 0 && free_waiter(&w1) == 0);
    puts("PASS zero_redirect660");
    return 0;
}
