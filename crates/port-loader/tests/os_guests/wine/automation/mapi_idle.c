// Idle routines are dispatched only on the initializing Win32 queue.
#undef _WIN32_WINNT
#include "check.h"
#include <mapiutil.h>
#define ENTRY(f, name, ordinal)                              \
    __typeof__(&f) p##f = (void *)GetProcAddress(dll, name); \
    CHECK(p##f && (uintptr_t)p##f == (uintptr_t)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

struct state {
    FTG tag;
    __typeof__(&DeregisterIdleRoutine) remove;
    DWORD tid;
    volatile int calls;
};
static BOOL WINAPI wrong(void *p) {
    if (p)
        ((struct state *)p)->calls = 999;
    return FALSE;
}
static BOOL WINAPI once(void *p) {
    struct state *s = p;
    s->tid = GetCurrentThreadId();
    ++s->calls;
    s->remove(s->tag);
    return FALSE;
}
static int run(HMODULE dll) {
    ENTRY(MAPIInitIdle, "MAPIInitIdle@4", 49);
    ENTRY(MAPIDeinitIdle, "MAPIDeinitIdle@0", 50);
    ENTRY(FtgRegisterIdleRoutine, "FtgRegisterIdleRoutine@20", 52);
    ENTRY(EnableIdleRoutine, "EnableIdleRoutine@8", 53);
    ENTRY(DeregisterIdleRoutine, "DeregisterIdleRoutine@4", 54);
    ENTRY(ChangeIdleRoutine, "ChangeIdleRoutine@28", 55);
    struct state first = {0}, second = {0};
    first.remove = pDeregisterIdleRoutine;
    second.remove = pDeregisterIdleRoutine;
    CHECK(pMAPIInitIdle(&first) == 1);
    CHECK(pFtgRegisterIdleRoutine(once, &first, 1, 1, FIROINTERVAL) == NULL);
    CHECK(pMAPIInitIdle(NULL) == 0 && pMAPIInitIdle(NULL) == 0);
    pMAPIDeinitIdle();
    CHECK(pFtgRegisterIdleRoutine(NULL, &first, 1, 1, FIROINTERVAL) == NULL);
    CHECK(pFtgRegisterIdleRoutine(once, &first, 0, 1, FIROINTERVAL) == NULL);
    CHECK(pFtgRegisterIdleRoutine(once, &first, 1, 1, FIROINTERVAL | FIROWAIT) == NULL);
    first.tag = pFtgRegisterIdleRoutine(wrong, &second, -1, 6000, FIROINTERVAL | FIRODISABLED);
    CHECK(first.tag);
    pChangeIdleRoutine(first.tag, once, &first, 3, 0, 0, FIRCPFN | FIRCPV | FIRCPRI | FIRCCSEC);
    second.tag = pFtgRegisterIdleRoutine(once, &second, -1, 0, FIROWAIT);
    CHECK(second.tag && second.tag != first.tag);
    pEnableIdleRoutine(first.tag, TRUE);
    DWORD tid = GetCurrentThreadId(), start = GetTickCount();
    MSG msg;
    CHECK(PostThreadMessageW(tid, WM_APP + 37, 0x321, 0));
    while (!first.calls && GetTickCount() - start < 2000) {
        PeekMessageW(&msg, NULL, WM_APP + 37, WM_APP + 37, PM_NOREMOVE);
        Sleep(1);
    }
    CHECK(first.calls == 1 && first.tid == tid && second.calls == 0);
    CHECK(PeekMessageW(&msg, NULL, WM_APP + 37, WM_APP + 37, PM_REMOVE) && msg.wParam == 0x321);
    start = GetTickCount();
    while (!second.calls && GetTickCount() - start < 2000) {
        PeekMessageW(&msg, NULL, WM_APP + 37, WM_APP + 37, PM_NOREMOVE);
        Sleep(1);
    }
    CHECK(second.calls == 1 && second.tid == tid);
    pDeregisterIdleRoutine(first.tag);
    pMAPIDeinitIdle();
    CHECK(pFtgRegisterIdleRoutine(once, &first, 1, 1, FIROWAIT) == NULL);
    return 0;
}

int main(void) {
    const WCHAR *names[] = {L"mapi32.dll", L"mapistub.dll"};
    for (unsigned i = 0; i < 2; i++) {
        HMODULE dll = LoadLibraryW(names[i]);
        CHECK(dll && !run(dll));
        CHECK(FreeLibrary(dll));
    }
    puts("PASS mapi_idle");
    return 0;
}
