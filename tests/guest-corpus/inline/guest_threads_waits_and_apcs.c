
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

typedef struct {
    HANDLE batch_queued;
    HANDLE worker_step;
    volatile LONG apc_log[8];
    volatile LONG apc_count;
    DWORD sleep_ret;
    DWORD wfso_ret;
    DWORD wfmo_ret;
    HANDLE ev_wait_target;
    HANDLE ev_dummy;
} ApcCtx;

static void WINAPI test_apc_proc(ULONG_PTR param) {
    ApcCtx *ctx = (ApcCtx *)(uintptr_t)(param & ~((ULONG_PTR)0xFULL));
    LONG tag = (LONG)(param & 0xFULL);
    LONG idx = InterlockedIncrement(&ctx->apc_count) - 1;
    if (idx >= 0 && idx < 8) {
        ctx->apc_log[idx] = tag;
    }
}

static DWORD WINAPI apc_worker(LPVOID lp) {
    ApcCtx *ctx = (ApcCtx *)lp;
    SetEvent(ctx->worker_step);
    /* Both callbacks must be pending when SleepEx enters the first alertable wait. */
    CHECK(WaitForSingleObject(ctx->batch_queued, 5000) == WAIT_OBJECT_0, "wait for first APC batch");
    ctx->sleep_ret = SleepEx(10000, TRUE);
    SetEvent(ctx->worker_step);

    /* Wait alertably in WaitForSingleObjectEx on unsignaled event. */
    ctx->wfso_ret = WaitForSingleObjectEx(ctx->ev_wait_target, 10000, TRUE);
    SetEvent(ctx->worker_step);

    /* Wait alertably in WaitForMultipleObjectsEx on two unsignaled events. */
    HANDLE hs[2] = { ctx->ev_dummy, ctx->ev_wait_target };
    ctx->wfmo_ret = WaitForMultipleObjectsEx(2, hs, FALSE, 10000, TRUE);
    return 0x55AAu;
}

typedef struct {
    HANDLE ev1;
    HANDLE ev2;
} SignalPair;

static DWORD WINAPI delayed_signaler(LPVOID lp) {
    SignalPair *sp = (SignalPair *)lp;
    Sleep(30);
    SetEvent(sp->ev1);
    Sleep(30);
    SetEvent(sp->ev2);
    return 0;
}

typedef struct {
    SRWLOCK lock;
    CONDITION_VARIABLE cv;
    int value;
} CondState;

static DWORD WINAPI cond_notifier(LPVOID lp) {
    CondState *cs = (CondState *)lp;
    Sleep(25);
    AcquireSRWLockExclusive(&cs->lock);
    cs->value = 42;
    ReleaseSRWLockExclusive(&cs->lock);
    WakeAllConditionVariable(&cs->cv);
    return 0;
}

int main(void) {
    /* 1. Manual/auto events, semaphore, recursive mutex */
    HANDLE ev_auto = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE ev_manual = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev_auto && ev_manual, "CreateEventW");
    CHECK(WaitForSingleObject(ev_auto, 0) == WAIT_TIMEOUT, "auto event initially unsignaled");
    CHECK(SetEvent(ev_auto), "SetEvent auto");
    CHECK(WaitForSingleObject(ev_auto, 0) == WAIT_OBJECT_0, "auto event first wait succeeds");
    CHECK(WaitForSingleObject(ev_auto, 0) == WAIT_TIMEOUT, "auto event auto-resets after wait");

    CHECK(SetEvent(ev_manual), "SetEvent manual");
    CHECK(WaitForSingleObject(ev_manual, 0) == WAIT_OBJECT_0, "manual event wait 1");
    CHECK(WaitForSingleObject(ev_manual, 0) == WAIT_OBJECT_0, "manual event stays signaled");
    CHECK(ResetEvent(ev_manual), "ResetEvent manual");
    CHECK(WaitForSingleObject(ev_manual, 0) == WAIT_TIMEOUT, "manual event reset");

    HANDLE sem = CreateSemaphoreW(NULL, 2, 3, NULL);
    CHECK(sem != NULL, "CreateSemaphoreW");
    CHECK(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0, "sem 1");
    CHECK(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0, "sem 2");
    CHECK(WaitForSingleObject(sem, 0) == WAIT_TIMEOUT, "sem empty");
    LONG prev = -1;
    CHECK(ReleaseSemaphore(sem, 2, &prev) && prev == 0, "ReleaseSemaphore prev==0");
    CHECK(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0, "sem after release");

    HANDLE mtx = CreateMutexW(NULL, FALSE, NULL);
    CHECK(mtx != NULL, "CreateMutexW");
    CHECK(WaitForSingleObject(mtx, 0) == WAIT_OBJECT_0, "mutex lock 1");
    CHECK(WaitForSingleObject(mtx, 0) == WAIT_OBJECT_0, "mutex recursive lock 2");
    CHECK(ReleaseMutex(mtx), "mutex unlock 1");
    CHECK(ReleaseMutex(mtx), "mutex unlock 2");

    CloseHandle(ev_auto);
    CloseHandle(ev_manual);
    CloseHandle(sem);
    CloseHandle(mtx);
    printf("CORPUS_THREADS: events_sem_mutex ok\n");

    /* 2. WaitForMultipleObjects (bWaitAll=FALSE and bWaitAll=TRUE) */
    HANDLE e0 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE e1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE e2 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE arr3[3] = { e0, e1, e2 };
    SetEvent(e1);
    DWORD w = WaitForMultipleObjects(3, arr3, FALSE, 1000);
    CHECK(w == WAIT_OBJECT_0 + 1, "WFMO(bWaitAll=FALSE) returns exact signaled index 1");

    ResetEvent(e1);
    SignalPair sp = { e0, e2 };
    HANDLE sig_th = CreateThread(NULL, 0, delayed_signaler, &sp, 0, NULL);
    CHECK(sig_th != NULL, "CreateThread delayed_signaler");
    HANDLE arr2[2] = { e0, e2 };
    w = WaitForMultipleObjects(2, arr2, TRUE, 5000);
    CHECK(w == WAIT_OBJECT_0, "WFMO(bWaitAll=TRUE) succeeds once both signaled");
    CHECK(WaitForSingleObject(sig_th, 5000) == WAIT_OBJECT_0, "join signaler");
    CloseHandle(sig_th);
    CloseHandle(e0);
    CloseHandle(e1);
    CloseHandle(e2);
    printf("CORPUS_THREADS: wfmo_any_and_all ok\n");

    /* 3. SRWLOCK + CONDITION_VARIABLE */
    CondState cs;
    InitializeSRWLock(&cs.lock);
    InitializeConditionVariable(&cs.cv);
    cs.value = 0;
    HANDLE cv_th = CreateThread(NULL, 0, cond_notifier, &cs, 0, NULL);
    CHECK(cv_th != NULL, "CreateThread cond_notifier");
    AcquireSRWLockExclusive(&cs.lock);
    while (cs.value != 42) {
        CHECK(SleepConditionVariableSRW(&cs.cv, &cs.lock, 5000, 0), "SleepConditionVariableSRW");
    }
    ReleaseSRWLockExclusive(&cs.lock);
    CHECK(WaitForSingleObject(cv_th, 5000) == WAIT_OBJECT_0, "join cond_notifier");
    CloseHandle(cv_th);
    printf("CORPUS_THREADS: srw_condvar ok\n");

    /* 4. Alertable waits + QueueUserAPC FIFO delivery */
    ApcCtx *ctx = (ApcCtx *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ctx != NULL && (((uintptr_t)ctx & 0xFULL) == 0), "aligned ApcCtx");
    ctx->batch_queued = CreateEventW(NULL, FALSE, FALSE, NULL);
    ctx->worker_step = CreateEventW(NULL, FALSE, FALSE, NULL);
    ctx->ev_wait_target = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx->ev_dummy = CreateEventW(NULL, TRUE, FALSE, NULL);

    HANDLE apc_th = CreateThread(NULL, 0, apc_worker, ctx, 0, NULL);
    CHECK(apc_th != NULL, "CreateThread apc_worker");
    CHECK(WaitForSingleObject(ctx->worker_step, 5000) == WAIT_OBJECT_0, "wait apc_worker ready");

    /* Queue two APCs to verify FIFO order and WAIT_IO_COMPLETION */
    CHECK(QueueUserAPC(test_apc_proc, apc_th, ((ULONG_PTR)ctx) | 1u) != 0, "QueueUserAPC #1");
    CHECK(QueueUserAPC(test_apc_proc, apc_th, ((ULONG_PTR)ctx) | 2u) != 0, "QueueUserAPC #2");
    CHECK(SetEvent(ctx->batch_queued), "release first APC batch");
    CHECK(WaitForSingleObject(ctx->worker_step, 5000) == WAIT_OBJECT_0, "worker finished SleepEx");
    CHECK(ctx->sleep_ret == WAIT_IO_COMPLETION, "SleepEx returned WAIT_IO_COMPLETION");
    CHECK(ctx->apc_count == 2 && ctx->apc_log[0] == 1 && ctx->apc_log[1] == 2,
          "SleepEx delivered APCs #1 and #2 in FIFO order");
    printf("CORPUS_THREADS: alertable_sleepex_apc ok\n");

    Sleep(30); /* let worker enter WaitForSingleObjectEx */
    CHECK(QueueUserAPC(test_apc_proc, apc_th, ((ULONG_PTR)ctx) | 3u) != 0, "QueueUserAPC #3");
    CHECK(WaitForSingleObject(ctx->worker_step, 5000) == WAIT_OBJECT_0, "worker finished WFSOEx");
    CHECK(ctx->wfso_ret == WAIT_IO_COMPLETION, "WFSOEx returned WAIT_IO_COMPLETION");
    CHECK(ctx->apc_count == 3 && ctx->apc_log[2] == 3, "WFSOEx delivered APC #3");

    Sleep(30); /* let worker enter WaitForMultipleObjectsEx */
    CHECK(QueueUserAPC(test_apc_proc, apc_th, ((ULONG_PTR)ctx) | 4u) != 0, "QueueUserAPC #4");
    CHECK(WaitForSingleObject(apc_th, 5000) == WAIT_OBJECT_0, "join apc_worker");
    CHECK(ctx->wfmo_ret == WAIT_IO_COMPLETION, "WFMOEx returned WAIT_IO_COMPLETION");
    CHECK(ctx->apc_count == 4, "all 4 APCs ran");
    CHECK(ctx->apc_log[0] == 1 && ctx->apc_log[1] == 2 && ctx->apc_log[2] == 3 && ctx->apc_log[3] == 4,
          "APC FIFO order 1,2,3,4");

    DWORD exit_code = 0;
    CHECK(GetExitCodeThread(apc_th, &exit_code) && exit_code == 0x55AAu, "GetExitCodeThread == 0x55AA");
    CloseHandle(apc_th);
    CloseHandle(ctx->batch_queued);
    CloseHandle(ctx->worker_step);
    CloseHandle(ctx->ev_wait_target);
    CloseHandle(ctx->ev_dummy);
    VirtualFree(ctx, 0, MEM_RELEASE);
    printf("CORPUS_THREADS: alertable_wfsoex_wfmoex_apc ok\n");
    printf("CORPUS_THREADS: PASS ALL\n");
    fflush(stdout);
    return 0;
}
