// Win11 26100.863: clock request nesting, reconnect replay and release.
#undef _WIN32_WINNT
#define _WIN32_WINNT 0x0601
#include "check.h"

typedef LONG (WINAPI *Boost)(BOOL);
typedef LONG (WINAPI *Connect)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *ClockWait)(ULONG, const HANDLE *, ULONG);
static Boost boost;

static DWORD WINAPI release_clock(void *unused) {
    (void)unused;
    return (DWORD)boost(FALSE);
}

int main(void) {
    HMODULE u = LoadLibraryW(L"win32u.dll");
    CHECK(u);
    boost = (Boost)(void *)GetProcAddress(u, "NtDCompositionBoostCompositorClock");
    Connect connect_peer = (Connect)(void *)GetProcAddress(u, "NtDCompositionCreateConnection");
    ClockWait tick = (ClockWait)(void *)GetProcAddress(u, "NtDCompositionWaitForCompositorClock");
    CHECK(boost && connect_peer && tick);
    SetLastError(0x41336789);
    CHECK(boost(0) == (LONG)0xc0000001);
    CHECK(boost(2) == 0 && boost(-1) == 0);
    CHECK(GetLastError() == 0x41336789);

    HANDLE a = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE b = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE limited = CreateEventExW(NULL, NULL, 0, SYNCHRONIZE);
    HANDLE peer = INVALID_HANDLE_VALUE;
    CHECK(a && b && limited);
    CHECK(connect_peer(1, limited, &peer) == (LONG)0xc0000022);
    CHECK(peer == INVALID_HANDLE_VALUE && CloseHandle(limited));
    CHECK(connect_peer(1, a, &peer) == 0);
    CHECK(WaitForSingleObject(a, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(a, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(peer));
    CHECK(connect_peer(1, b, &peer) == 0);
    CHECK(WaitForSingleObject(b, 0) == WAIT_OBJECT_0);
    CHECK(boost(0) == 0);
    CHECK(WaitForSingleObject(b, 0) == WAIT_TIMEOUT);

    HANDLE worker = CreateThread(NULL, 0, release_clock, NULL, 0, NULL);
    CHECK(worker && WaitForSingleObject(b, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
    DWORD code = 1;
    CHECK(GetExitCodeThread(worker, &code) && code == 0 && CloseHandle(worker));
    CHECK(WaitForSingleObject(a, 0) == WAIT_TIMEOUT);
    CHECK(boost(0) == (LONG)0xc0000001);

    // Fixed-refresh targets defer new enables. No clock tick or peer wake.
    CHECK(boost(1) == 0);
    CHECK(tick(1, &b, 0) == WAIT_TIMEOUT);
    CHECK(boost(0) == 0);
    CHECK(WaitForSingleObject(b, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(peer) && CloseHandle(a) && CloseHandle(b));
    puts("PASS zero_clock650");
    return 0;
}
