#define WITH_POOLS 1
// NT threadpool, guest x64. Exercises callbacks through the Win64 guest bridge.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(symbol, result, ...)                                              \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(nt, #symbol); \
    CHECK(symbol != NULL)
typedef void(WINAPI *work_cb)(void *, void *, void *);
typedef void(WINAPI *wait_cb)(void *, void *, void *, DWORD);
typedef void(WINAPI *single_cb)(void *, void *);
static LONG(WINAPI *may_run_long)(void *);
static void(WINAPI *disassociate)(void *);
static void(WINAPI *on_event)(void *, HANDLE);
static void(WINAPI *on_semaphore)(void *, HANDLE, DWORD);
struct state {
    void *expected;
    HANDLE done, semaphore, release;
    volatile LONG long_first, long_second;
    volatile DWORD count, status, cancels, finalized;
    void *instance;
};

static void WINAPI work(void *instance, void *ctx, void *object) {
    struct state *s = ctx;
    if (!instance || object != s->expected)
        return;
    s->count++;
    s->instance = instance;
#ifdef WITH_POOLS
    s->long_first = may_run_long(instance);
    s->long_second = may_run_long(instance);
#endif
    on_semaphore(instance, s->semaphore, 2);
    on_event(instance, s->done);
    s->status = WaitForSingleObject(s->done, 0);
}
static void WINAPI finalize(void *instance, void *ctx) {
    struct state *s = ctx;
    if (instance && s->instance == instance && s->status == WAIT_TIMEOUT && !may_run_long(instance) &&
        WaitForSingleObject(s->done, 0) == WAIT_TIMEOUT)
        s->finalized++;
}
static void WINAPI detach(void *instance, void *ctx, void *object) {
    struct state *s = ctx;
    if (!instance || object != s->expected)
        return;
    on_event(instance, s->done);
    disassociate(instance);
    disassociate(instance);
    s->status = WaitForSingleObject(s->release, 5000);
}
static void WINAPI win32_timer(PTP_CALLBACK_INSTANCE instance, void *ctx, PTP_TIMER timer) {
    struct state *s = ctx;
    if (timer == s->expected)
        on_event(instance, s->done);
}
static void WINAPI waited(void *instance, void *ctx, void *object, DWORD status) {
    struct state *s = ctx;
    if (!instance || object != s->expected)
        return;
    s->count++;
    s->status = status;
    on_event(instance, s->done);
}
static void WINAPI canceled(void *ctx, void *cleanup) {
    if (ctx == cleanup)
        ((struct state *)ctx)->cancels++;
}
static void WINAPI simple(void *instance, void *ctx) {
    on_event(instance, ((struct state *)ctx)->done);
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(TpAllocWork, LONG, void **, work_cb, void *, void *);
    BIND(TpPostWork, void, void *);
    BIND(TpWaitForWork, void, void *, BOOL);
    BIND(TpReleaseWork, void, void *);
    BIND(TpSimpleTryPost, LONG, single_cb, void *, void *);
    BIND(TpAllocTimer, LONG, void **, work_cb, void *, void *);
    BIND(TpSetTimer, void, void *, const LONGLONG *, LONG, LONG);
    BIND(TpSetTimerEx, BOOL, void *, const LONGLONG *, LONG, LONG);
    BIND(TpIsTimerSet, BOOL, void *);
    BIND(TpWaitForTimer, void, void *, BOOL);
    BIND(TpReleaseTimer, void, void *);
    BIND(TpAllocWait, LONG, void **, wait_cb, void *, void *);
    BIND(TpSetWait, void, void *, HANDLE, const LONGLONG *);
    BIND(TpWaitForWait, void, void *, BOOL);
    BIND(TpReleaseWait, void, void *);
    BIND(TpAllocCleanupGroup, LONG, void **);
    BIND(TpReleaseCleanupGroupMembers, void, void *, BOOL, void *);
    BIND(TpReleaseCleanupGroup, void, void *);
    on_event = (void *)GetProcAddress(nt, "TpCallbackSetEventOnCompletion");
    on_semaphore = (void *)GetProcAddress(nt, "TpCallbackReleaseSemaphoreOnCompletion");
    may_run_long = (void *)GetProcAddress(nt, "TpCallbackMayRunLong");
    disassociate = (void *)GetProcAddress(nt, "TpDisassociateCallback");
    CHECK(on_event && on_semaphore && may_run_long && disassociate);

    struct state s = {0};
    s.done = CreateEventW(NULL, TRUE, FALSE, NULL);
    s.semaphore = CreateSemaphoreW(NULL, 0, 2, NULL);
    HANDLE trigger = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(s.done && s.semaphore && trigger);
    s.release = trigger;
    BYTE env[73] = {0};
    env[1] = 3;
    env[61] = 4;
    env[65] = 72;
    SetLastError(0xcafe);
    CHECK(TpAllocWork(&s.expected, work, &s, env + 1) == (LONG)0xc000000d);
    CHECK(!s.expected && GetLastError() == 0xcafe);
    env[61] = 1;
    CHECK(TpAllocWork(&s.expected, (work_cb)(ULONG_PTR)1, &s, env + 1) == (LONG)0xc000000d);
    CHECK(TpAllocTimer(&s.expected, (work_cb)(ULONG_PTR)1, &s, env + 1) == (LONG)0xc000000d);
    CHECK(TpAllocWait(&s.expected, (wait_cb)(ULONG_PTR)1, &s, env + 1) == (LONG)0xc000000d);
    CHECK(!s.expected && GetLastError() == 0xcafe);
#ifdef WITH_POOLS
    BIND(TpAllocPool, LONG, void **, void *);
    BIND(TpReleasePool, void, void *);
    BIND(TpSetPoolMinThreads, BOOL, void *, DWORD);
    BIND(TpSetPoolMaxThreads, void, void *, DWORD);
    BIND(TpSetPoolStackInformation, LONG, void *, SIZE_T *);
    BIND(TpQueryPoolStackInformation, LONG, void *, SIZE_T *);
    void *pool = NULL;
    CHECK(!TpAllocPool(&pool, NULL) && pool);
    SIZE_T stack[2] = {1024 * 1024, 64 * 1024}, query[2] = {0};
    CHECK(!TpSetPoolStackInformation(pool, stack));
    CHECK(!TpQueryPoolStackInformation(pool, query));
    CHECK(!memcmp(stack, query, sizeof(stack)));
    TpSetPoolMaxThreads(pool, 1);
    CHECK(TpSetPoolMinThreads(pool, 1));
    memcpy(env + 9, &pool, sizeof(pool));
#endif

    BYTE out[10] = {0xa5};
    out[9] = 0xa5;
    CHECK(!TpAllocWork((void **)(out + 1), work, &s, env + 1));
    memcpy(&s.expected, out + 1, sizeof(s.expected));
    CHECK(s.expected && out[0] == 0xa5 && out[9] == 0xa5);
    TpPostWork(s.expected);
    TpWaitForWork(s.expected, FALSE);
    CHECK(s.count == 1 && s.status == WAIT_TIMEOUT);
#ifdef WITH_POOLS
    CHECK(s.long_first == (LONG)0xc0000129 && !s.long_second);
#endif
    CHECK(WaitForSingleObject(s.done, 0) == WAIT_OBJECT_0 && ResetEvent(s.done));
    CHECK(WaitForSingleObject(s.semaphore, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(s.semaphore, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(s.semaphore, 0) == WAIT_TIMEOUT);
    TpReleaseWork(s.expected);
    CHECK(!TpAllocWork(&s.expected, detach, &s, env + 1));
    TpPostWork(s.expected);
    TpWaitForWork(s.expected, FALSE);
    CHECK(WaitForSingleObject(s.done, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(trigger));
    CHECK(WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0 && ResetEvent(s.done));
    CHECK(s.status == WAIT_OBJECT_0);
    CloseThreadpoolWork((PTP_WORK)s.expected);
    CHECK(!TpSimpleTryPost(simple, &s, env + 1));
    CHECK(WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0 && ResetEvent(s.done));

    HMODULE module = GetModuleHandleW(L"kernel32.dll");
    CHECK(module);
    uintptr_t tagged = (uintptr_t)module | 1;
    single_cb finalizer = finalize;
    memcpy(env + 33, &tagged, sizeof(tagged));
    memcpy(env + 49, &finalizer, sizeof(finalizer));
    env[57] = 1;
    s.expected = NULL;
    SetLastError(0xcafe);
    CHECK(TpAllocTimer(&s.expected, work, &s, env + 1) == (LONG)0xc0000008);
    CHECK(!s.expected && GetLastError() == 0xcafe);
    memcpy(env + 33, &module, sizeof(module));
    CHECK(!TpAllocTimer(&s.expected, work, &s, env + 1));
    memset(env + 33, 0, 28); // Library, finalizer and flag are copied on allocation.
    CHECK(!TpIsTimerSet(s.expected));
    LONGLONG due = -600000000;
    CHECK(!TpSetTimerEx(s.expected, &due, 0, 0));
    CHECK(TpIsTimerSet(s.expected));
    CHECK(TpSetTimerEx(s.expected, NULL, 0, 0));
    CHECK(!TpIsTimerSet(s.expected));
    due = 0;
    TpSetTimer(s.expected, &due, 0, 0);
    TpWaitForTimer(s.expected, FALSE);
    CHECK(s.count == 2 && s.status == WAIT_TIMEOUT && s.finalized == 1);
#ifdef WITH_POOLS
    CHECK(!s.long_first && !s.long_second);
#endif
    CHECK(WaitForSingleObject(s.done, 0) == WAIT_OBJECT_0 && ResetEvent(s.done));
    CHECK(TpIsTimerSet(s.expected));
    TpReleaseTimer(s.expected);

    s.expected = CreateThreadpoolTimer(win32_timer, &s, NULL);
    CHECK(s.expected != NULL);
    TpSetTimer(s.expected, &due, 0, 0);
    TpWaitForTimer(s.expected, FALSE);
    CHECK(WaitForSingleObject(s.done, 0) == WAIT_OBJECT_0 && ResetEvent(s.done));
    TpReleaseTimer(s.expected);

    CHECK(!TpAllocWait(&s.expected, waited, &s, env + 1));
    TpSetWait(s.expected, trigger, NULL);
    CHECK(SetEvent(trigger));
    CHECK(WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0 && ResetEvent(s.done));
    TpWaitForWait(s.expected, FALSE);
    CHECK(s.count == 3 && s.status == WAIT_OBJECT_0);
    due = -100000;
    TpSetWait(s.expected, trigger, &due);
    CHECK(WaitForSingleObject(s.done, 5000) == WAIT_OBJECT_0 && ResetEvent(s.done));
    TpWaitForWait(s.expected, FALSE);
    CHECK(s.count == 4 && s.status == WAIT_TIMEOUT);
    TpSetWait(s.expected, NULL, NULL);
    TpReleaseWait(s.expected);

    void *group = NULL;
    CHECK(!TpAllocCleanupGroup(&group) && group);
    single_cb cancel = canceled;
    memcpy(env + 17, &group, sizeof(group));
    memcpy(env + 25, &cancel, sizeof(cancel));
    CHECK(!TpAllocWork(&s.expected, work, &s, env + 1));
    TpReleaseCleanupGroupMembers(group, TRUE, &s);
    CHECK(s.cancels == 1 && s.count == 4);
    TpReleaseCleanupGroup(group);
#ifdef WITH_POOLS
    TpReleasePool(pool);
#endif
    CHECK(CloseHandle(s.done) && CloseHandle(s.semaphore) && CloseHandle(trigger));
    puts("PASS ntdll_tp");
    return 0;
}
