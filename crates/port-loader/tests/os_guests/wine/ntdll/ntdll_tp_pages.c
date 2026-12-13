// TP V3 environment, timer handle and signed deadline at odd addresses in a
// readable/writable 4 KiB guest page sharing a 16 KiB host page with NOACCESS.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(symbol, result, ...)                                              \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(nt, #symbol); \
    CHECK(symbol != NULL)
typedef void(WINAPI *timer_cb)(void *, void *, void *);
struct call {
    HANDLE done;
    void *expected;
    volatile DWORD calls;
};
static void(WINAPI *on_return)(void *, HANDLE);
static void WINAPI callback(void *instance, void *context, void *timer) {
    struct call *state = context;
    if (!instance || timer != state->expected)
        return;
    state->calls++;
    on_return(instance, state->done);
}
int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(TpAllocTimer, LONG, void **, timer_cb, void *, void *);
    BIND(TpIsTimerSet, BOOL, void *);
    BIND(TpSetTimerEx, BOOL, void *, const LONGLONG *, LONG, LONG);
    BIND(TpWaitForTimer, void, void *, BOOL);
    BIND(TpReleaseTimer, void, void *);
    on_return = (void *)GetProcAddress(nt, "TpCallbackSetEventOnCompletion");
    CHECK(on_return);

    struct call state = {0};
    state.done = CreateEventW(NULL, TRUE, FALSE, NULL);
    BYTE *pages = VirtualAlloc(NULL, 16384, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(state.done && pages);
    BYTE *env = pages + 1;
    env[0] = 3;
    env[60] = 1;
    env[64] = 72;
    memset(pages + 96, 0x6d, 10);
    memset(pages + 4093, 0x4b, 8);
    void **out = (void **)(pages + 97);
    LONGLONG *due = (LONGLONG *)(pages + 125);
    BYTE *crossing = pages + 4093;
    DWORD old = 0;
    CHECK(VirtualProtect(pages + 4096, 4096, PAGE_NOACCESS, &old) && old == PAGE_READWRITE);
    SetLastError(0xbead);
    CHECK(TpAllocTimer((void **)crossing, callback, &state, env) == (LONG)0xc000000d);
    CHECK(TpAllocTimer(out, callback, &state, crossing) == (LONG)0xc000000d);
    CHECK(!TpAllocTimer(out, callback, &state, env));
    CHECK(GetLastError() == 0xbead);
    CHECK(VirtualProtect(pages + 4096, 4096, PAGE_READWRITE, &old) && old == PAGE_NOACCESS);
    CHECK(pages[96] == 0x6d && pages[105] == 0x6d);
    memcpy(&state.expected, out, sizeof(state.expected));
    CHECK(state.expected);
    for (unsigned i = 0; i < 8; ++i)
        CHECK(crossing[i] == 0x4b);
    CHECK(VirtualProtect(pages + 4096, 4096, PAGE_NOACCESS, &old) && old == PAGE_READWRITE);
    CHECK(!TpSetTimerEx(state.expected, (LONGLONG *)crossing, 0, 0));
    CHECK(!TpIsTimerSet(state.expected));
    CHECK(!TpSetTimerEx(state.expected, due, 0, 0));
    TpWaitForTimer(state.expected, FALSE);
    CHECK(WaitForSingleObject(state.done, 0) == WAIT_OBJECT_0 && state.calls == 1);
    TpReleaseTimer(state.expected);
    CHECK(VirtualProtect(pages + 4096, 4096, PAGE_READWRITE, &old) && old == PAGE_NOACCESS);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) && CloseHandle(state.done));
    puts("PASS ntdll_tp_pages");
    return 0;
}
