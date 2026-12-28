// Desktop PPL context behavior and the native adapter's guest callback.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(T, F, N, ...)                                      \
    T(WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F != NULL)
typedef struct {
    DWORD issuer;
    volatile LONG called;
    volatile LONG bad;
    HANDLE event;
} tally;

static void WINAPI run(void *context) {
    tally *t = context;
    if (GetCurrentThreadId() == t->issuer)
        InterlockedIncrement(&t->bad);
    InterlockedIncrement(&t->called);
    if (!SetEvent(t->event))
        InterlockedIncrement(&t->bad);
}

static int check_dll(const char *name) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(int, schedule, "?_Schedule_chore@details@Concurrency@@YAHPEAU_Threadpool_chore@12@@Z", void *);
    BIND(int, resubmit, "?_Reschedule_chore@details@Concurrency@@YAHPEBU_Threadpool_chore@12@@Z",
         const void *);
    BIND(void, release, "?_Release_chore@details@Concurrency@@YAXPEAU_Threadpool_chore@12@@Z", void *);
    BIND(void *, context, "??0task_continuation_context@Concurrency@@AEAA@XZ", void *);
    BIND(void, assign, "?_Assign@_ContextCallback@details@Concurrency@@AEAAXPEAX@Z", void *, void *);
    BIND(void, capture, "?_Capture@_ContextCallback@details@Concurrency@@AEAAXXZ", void *);
    BIND(void, reset, "?_Reset@_ContextCallback@details@Concurrency@@AEAAXXZ", void *);
    BIND(BYTE, sta, "?_IsCurrentOriginSTA@_ContextCallback@details@Concurrency@@CA_NXZ", void);
    BIND(BYTE, nonblocking, "?_IsNonBlockingThread@_Task_impl_base@details@Concurrency@@SA_NXZ", void);
    BYTE ctx[18], callback[16], initial[18];
    memset(ctx, 0x8e, sizeof ctx);
    memset(callback, 0x5c, sizeof callback);
    CHECK(context(ctx + 1) == ctx + 1 && ctx[0] == 0x8e && ctx[17] == 0x8e);
    for (unsigned i = 1; i < 10; i++)
        CHECK(!ctx[i]);
    memcpy(initial, ctx, sizeof ctx);
    assign(ctx + 1, callback);
    capture(ctx + 1);
    reset(ctx + 1);
    assign(ctx + 1, NULL);
    CHECK(!memcmp(initial, ctx, sizeof ctx) && !sta() && !nonblocking());
    for (unsigned i = 0; i < sizeof callback; i++)
        CHECK(callback[i] == 0x5c);

    BYTE raw[26];
    memset(raw, 0x69, sizeof raw);
    BYTE *chore = raw + 1;
    void(WINAPI * cb)(void *) = run;
    tally first = {GetCurrentThreadId(), 0, 0, NULL}, second = first;
    first.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(first.event);
    second.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(second.event);
    tally *arg = &first;
    memcpy(chore + 8, &cb, 8);
    memcpy(chore + 16, &arg, 8);
    CHECK(!schedule(chore));
    PTP_WORK work;
    memcpy(&work, chore, 8);
    CHECK(work && WaitForSingleObject(first.event, 5000) == WAIT_OBJECT_0);
    WaitForThreadpoolWorkCallbacks(work, FALSE);
    CHECK(first.called == 1 && first.bad == 0);
    arg = &second;
    memcpy(chore + 16, &arg, 8);
    CHECK(!resubmit(chore));
    CHECK(!memcmp(chore, &work, 8));
    CHECK(WaitForSingleObject(second.event, 5000) == WAIT_OBJECT_0);
    WaitForThreadpoolWorkCallbacks(work, FALSE);
    CHECK(first.called == 1 && !first.bad && second.called == 1 && !second.bad);
    release(chore);
    memcpy(&work, chore, 8);
    CHECK(!work && resubmit(chore) == -1);
    release(chore);
    CHECK(raw[0] == 0x69 && raw[25] == 0x69 && !memcmp(chore + 16, &arg, 8));
    CHECK(CloseHandle(first.event) && CloseHandle(second.event));
    return 0;
}

int main(void) {
    CHECK(!check_dll("msvcp140.dll"));
    CHECK(!check_dll("msvcp_win.dll"));
    puts("msvcp_chore ok");
    puts("PASS msvcp_chore");
    return 0;
}
