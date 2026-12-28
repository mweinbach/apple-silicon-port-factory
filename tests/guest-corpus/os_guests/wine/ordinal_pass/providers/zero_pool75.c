// Win64 dynamic guest test for historical retail shlwapi.dll ordinal-only
// (-noname) threadpool wait registration and termination exports:
//   #258 SHRegisterWaitForSingleObject
//   #259 SHUnregisterWait
//   #273 SHTerminateThreadPool
// Withheld failure-only ordinals (#272 SHSetThreadPoolLimits,
// #293 SHCancelUserWorkItems) remain unwired.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_SHUTDOWN_IN_PROGRESS
#define ERROR_SHUTDOWN_IN_PROGRESS 1115u
#endif
#ifndef ERROR_OBJECT_NOT_FOUND
#define ERROR_OBJECT_NOT_FOUND 4312u
#endif

#define TPS_KEEPALIVE 0x00000100u

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define PRIVATE_ORD(m, n, name) \
    CHECK(!GetProcAddress((m), "#" #n) && !GetProcAddress((m), #name))

typedef VOID (CALLBACK *wait_cb_t)(PVOID, BOOLEAN);
typedef HANDLE (WINAPI *sh_reg_wait_fn)(
    HANDLE, wait_cb_t, PVOID, DWORD, LPCSTR, DWORD
);
typedef BOOL (WINAPI *sh_unreg_wait_fn)(HANDLE);
typedef BOOL (WINAPI *sh_term_pool_fn)(void);

typedef struct {
    uint64_t tag;
    HANDLE done;
    volatile LONG *calls;
    volatile LONG *last_timed_out;
} OneshotPayload;

static VOID CALLBACK noop_cb(PVOID ctx, BOOLEAN timed_out) {
    (void)ctx;
    (void)timed_out;
}

static VOID CALLBACK oneshot_cb(PVOID ctx, BOOLEAN timed_out) {
    unsigned char *p = (unsigned char *)ctx;
    OneshotPayload payload;
    memcpy(&payload, p, sizeof(payload));
    payload.tag ^= 0x1122334455667788ULL;
    memcpy(p, &payload, sizeof(payload));
    InterlockedExchange(payload.last_timed_out, timed_out ? 1 : 0);
    InterlockedIncrement(payload.calls);
    if (payload.done) {
        SetEvent(payload.done);
    }
}

typedef struct {
    HANDLE target;
    HANDLE step;
    HANDLE timed_ev;
    volatile LONG signal_calls;
    volatile LONG timeout_calls;
} KeepAliveCtx;

static VOID CALLBACK keepalive_cb(PVOID ctx, BOOLEAN timed_out) {
    KeepAliveCtx *k = (KeepAliveCtx *)ctx;
    if (!timed_out) {
        ResetEvent(k->target);
        InterlockedIncrement(&k->signal_calls);
        SetEvent(k->step);
    } else {
        InterlockedIncrement(&k->timeout_calls);
        SetEvent(k->timed_ev);
    }
}

typedef struct {
    HANDLE entered;
    HANDLE release;
    volatile LONG finished;
} BlockingCtx;

static VOID CALLBACK blocking_cb(PVOID ctx, BOOLEAN timed_out) {
    BlockingCtx *b = (BlockingCtx *)ctx;
    (void)timed_out;
    SetEvent(b->entered);
    WaitForSingleObject(b->release, 5000);
    InterlockedIncrement(&b->finished);
}

typedef struct {
    sh_unreg_wait_fn unreg;
    HANDLE wait_handle;
    HANDLE done;
    BOOL result;
} UnregThreadCtx;

static DWORD WINAPI unreg_worker(LPVOID param) {
    UnregThreadCtx *u = (UnregThreadCtx *)param;
    u->result = u->unreg(u->wait_handle);
    SetEvent(u->done);
    return 0;
}

typedef struct {
    sh_unreg_wait_fn unreg;
    HANDLE wait_handle;
    HANDLE done;
    volatile LONG result;
    volatile LONG calls;
} SelfUnregCtx;

static VOID CALLBACK self_unreg_cb(PVOID ctx, BOOLEAN timed_out) {
    SelfUnregCtx *s = (SelfUnregCtx *)ctx;
    (void)timed_out;
    InterlockedIncrement(&s->calls);
    BOOL ok = s->unreg(s->wait_handle);
    InterlockedExchange(&s->result, ok ? 1 : 0);
    SetEvent(s->done);
}

typedef struct {
    sh_term_pool_fn term;
    BOOL result;
} TermThreadCtx;

static DWORD WINAPI term_worker(LPVOID param) {
    TermThreadCtx *t = (TermThreadCtx *)param;
    t->result = t->term();
    return 0;
}

typedef struct {
    HANDLE done;
    volatile LONG calls;
    volatile LONG timed_out;
} SimpleCtx;

static VOID CALLBACK simple_cb(PVOID ctx, BOOLEAN timed_out) {
    SimpleCtx *s = (SimpleCtx *)ctx;
    InterlockedExchange(&s->timed_out, timed_out ? 1 : 0);
    InterlockedIncrement(&s->calls);
    if (s->done) {
        SetEvent(s->done);
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    CHECK(k32 && shlwapi);
    CHECK(is_port_builtin(k32) && is_port_builtin(shlwapi));

    sh_reg_wait_fn pSHRegisterWaitForSingleObject = (sh_reg_wait_fn)ORD(shlwapi, 258);
    sh_unreg_wait_fn pSHUnregisterWait = (sh_unreg_wait_fn)ORD(shlwapi, 259);
    sh_term_pool_fn pSHTerminateThreadPool = (sh_term_pool_fn)ORD(shlwapi, 273);
    CHECK(pSHRegisterWaitForSingleObject && pSHUnregisterWait && pSHTerminateThreadPool);

    PRIVATE_ORD(shlwapi, 258, SHRegisterWaitForSingleObject);
    PRIVATE_ORD(shlwapi, 259, SHUnregisterWait);
    PRIVATE_ORD(shlwapi, 273, SHTerminateThreadPool);
    CHECK(!GetProcAddress(shlwapi, "SHSetThreadPoolLimits"));
    CHECK(!GetProcAddress(shlwapi, "SHCancelUserWorkItems"));

    // 1. Negative validation on #258 and #259.
    {
        HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ev != NULL);

        DWORD bad_flags[] = { 1u, 8u, 0x10u, 0x101u, 0xFFFFFFFFu };
        for (size_t i = 0; i < sizeof(bad_flags) / sizeof(bad_flags[0]); ++i) {
            SetLastError(0);
            CHECK(pSHRegisterWaitForSingleObject(
                ev, noop_cb, NULL, INFINITE, NULL, bad_flags[i]) == NULL);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }

        SetLastError(0);
        CHECK(pSHRegisterWaitForSingleObject(ev, NULL, NULL, INFINITE, NULL, 0) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(pSHRegisterWaitForSingleObject(
            ev, (wait_cb_t)(uintptr_t)0x1000u, NULL, INFINITE, NULL, 0) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(pSHRegisterWaitForSingleObject(NULL, noop_cb, NULL, INFINITE, NULL, 0) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        SetLastError(0);
        CHECK(pSHRegisterWaitForSingleObject(
            (HANDLE)(uintptr_t)0x1234u, noop_cb, NULL, INFINITE, NULL, 0) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        SetLastError(0);
        CHECK(pSHUnregisterWait(NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(pSHUnregisterWait((HANDLE)(uintptr_t)0x1234u) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        SetLastError(0);
        CHECK(pSHUnregisterWait(INVALID_HANDLE_VALUE) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        // Preserve LastError on success and ignore pszLibrary.
        SetLastError(0x4242u);
        HANDLE w = pSHRegisterWaitForSingleObject(
            ev, noop_cb, NULL, INFINITE, (LPCSTR)(uintptr_t)0x1000u, 0);
        CHECK(w != NULL);
        CHECK(GetLastError() == 0x4242u);

        CHECK(pSHUnregisterWait(w) == TRUE);
        CHECK(GetLastError() == 0x4242u);

        SetLastError(0);
        CHECK(pSHUnregisterWait(w) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        CHECK(CloseHandle(ev));
    }

    // 2. One-shot wait with unaligned guest context buffer + auto-removal.
    {
        HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE done = CreateEventW(NULL, FALSE, FALSE, NULL);
        CHECK(ev && done);

        volatile LONG calls = 0;
        volatile LONG last_timed_out = -1;
        OneshotPayload init;
        init.tag = 0x0102030405060708ULL;
        init.done = done;
        init.calls = &calls;
        init.last_timed_out = &last_timed_out;

        unsigned char raw[1 + sizeof(OneshotPayload) + 1];
        memset(raw, 0xA5, sizeof(raw));
        memcpy(raw + 1, &init, sizeof(init));

        HANDLE w = pSHRegisterWaitForSingleObject(
            ev, oneshot_cb, raw + 1, INFINITE, NULL, 0);
        CHECK(w != NULL);
        CHECK(WaitForSingleObject(done, 0) == WAIT_TIMEOUT);

        CHECK(SetEvent(ev));
        CHECK(WaitForSingleObject(done, 5000) == WAIT_OBJECT_0);
        CHECK(calls == 1);
        CHECK(last_timed_out == 0);

        OneshotPayload after;
        memcpy(&after, raw + 1, sizeof(after));
        CHECK(after.tag == (0x0102030405060708ULL ^ 0x1122334455667788ULL));
        CHECK(raw[0] == 0xA5 && raw[sizeof(raw) - 1] == 0xA5);

        SetLastError(0);
        CHECK(pSHUnregisterWait(w) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        // Re-signaling must not re-fire a one-shot wait.
        CHECK(SetEvent(ev));
        CHECK(WaitForSingleObject(done, 40) == WAIT_TIMEOUT);
        CHECK(calls == 1);

        CHECK(CloseHandle(ev));
        CHECK(CloseHandle(done));
    }

    // 3. Zero-timeout on signaled event (FALSE) and unsignaled pseudo-handle (TRUE).
    {
        HANDLE signaled = CreateEventW(NULL, FALSE, TRUE, NULL);
        HANDLE done_sig = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE done_proc = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(signaled && done_sig && done_proc);

        SimpleCtx sig_ctx = { done_sig, 0, -1 };
        HANDLE w1 = pSHRegisterWaitForSingleObject(signaled, simple_cb, &sig_ctx, 0, NULL, 0);
        CHECK(w1 != NULL);
        CHECK(WaitForSingleObject(done_sig, 5000) == WAIT_OBJECT_0);
        CHECK(sig_ctx.calls == 1 && sig_ctx.timed_out == 0);

        SimpleCtx proc_ctx = { done_proc, 0, -1 };
        HANDLE w2 = pSHRegisterWaitForSingleObject(
            GetCurrentProcess(), simple_cb, &proc_ctx, 0, NULL, 0);
        CHECK(w2 != NULL);
        CHECK(WaitForSingleObject(done_proc, 5000) == WAIT_OBJECT_0);
        CHECK(proc_ctx.calls == 1 && proc_ctx.timed_out == 1);

        CHECK(CloseHandle(signaled));
        CHECK(CloseHandle(done_sig));
        CHECK(CloseHandle(done_proc));
    }

    // 4. TPS_KEEPALIVE repeats on signal and auto-removes on timeout.
    {
        KeepAliveCtx kctx;
        memset(&kctx, 0, sizeof(kctx));
        kctx.target = CreateEventW(NULL, TRUE, FALSE, NULL);
        kctx.step = CreateEventW(NULL, FALSE, FALSE, NULL);
        kctx.timed_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(kctx.target && kctx.step && kctx.timed_ev);

        HANDLE w = pSHRegisterWaitForSingleObject(
            kctx.target, keepalive_cb, &kctx, 120, NULL, TPS_KEEPALIVE);
        CHECK(w != NULL);

        CHECK(SetEvent(kctx.target));
        CHECK(WaitForSingleObject(kctx.step, 5000) == WAIT_OBJECT_0);
        CHECK(kctx.signal_calls == 1);

        CHECK(SetEvent(kctx.target));
        CHECK(WaitForSingleObject(kctx.step, 5000) == WAIT_OBJECT_0);
        CHECK(kctx.signal_calls == 2);

        CHECK(WaitForSingleObject(kctx.timed_ev, 5000) == WAIT_OBJECT_0);
        CHECK(kctx.timeout_calls == 1);

        SetLastError(0);
        CHECK(pSHUnregisterWait(w) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        CHECK(SetEvent(kctx.target));
        CHECK(WaitForSingleObject(kctx.step, 40) == WAIT_TIMEOUT);
        CHECK(kctx.signal_calls == 2);

        CHECK(CloseHandle(kctx.target));
        CHECK(CloseHandle(kctx.step));
        CHECK(CloseHandle(kctx.timed_ev));
    }

    // 5. Synchronous drain on #259 and self-unregister inside TPS_KEEPALIVE callback.
    {
        HANDLE trigger = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE entered = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE release = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE unreg_done = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(trigger && entered && release && unreg_done);

        BlockingCtx bctx = { entered, release, 0 };
        HANDLE w = pSHRegisterWaitForSingleObject(
            trigger, blocking_cb, &bctx, INFINITE, NULL, TPS_KEEPALIVE);
        CHECK(w != NULL);

        CHECK(SetEvent(trigger));
        CHECK(WaitForSingleObject(entered, 5000) == WAIT_OBJECT_0);

        UnregThreadCtx uctx = { pSHUnregisterWait, w, unreg_done, FALSE };
        HANDLE th = CreateThread(NULL, 0, unreg_worker, &uctx, 0, NULL);
        CHECK(th != NULL);

        CHECK(WaitForSingleObject(unreg_done, 40) == WAIT_TIMEOUT);
        CHECK(bctx.finished == 0);

        CHECK(SetEvent(release));
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CHECK(uctx.result == TRUE);
        CHECK(bctx.finished == 1);

        SetLastError(0);
        CHECK(pSHUnregisterWait(w) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        CHECK(CloseHandle(th));
        CHECK(CloseHandle(trigger));
        CHECK(CloseHandle(entered));
        CHECK(CloseHandle(release));
        CHECK(CloseHandle(unreg_done));

        // Self-unregister inside callback.
        HANDLE self_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE self_done = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(self_ev && self_done);

        SelfUnregCtx sctx = { pSHUnregisterWait, NULL, self_done, -1, 0 };
        HANDLE sw = pSHRegisterWaitForSingleObject(
            self_ev, self_unreg_cb, &sctx, INFINITE, NULL, TPS_KEEPALIVE);
        CHECK(sw != NULL);
        sctx.wait_handle = sw;

        CHECK(SetEvent(self_ev));
        CHECK(WaitForSingleObject(self_done, 5000) == WAIT_OBJECT_0);
        CHECK(sctx.calls == 1 && sctx.result == 1);

        SetLastError(0);
        CHECK(pSHUnregisterWait(sw) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        CHECK(CloseHandle(self_ev));
        CHECK(CloseHandle(self_done));
    }

    // 6. #273 SHTerminateThreadPool drains in-flight callbacks, rejects racing
    //    calls with ERROR_SHUTDOWN_IN_PROGRESS, cancels armed waits, and allows reuse.
    {
        HANDLE ev_a = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE ev_b = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE probe_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE entered = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE release = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE reuse_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE reuse_done = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ev_a && ev_b && probe_ev && entered && release && reuse_ev && reuse_done);

        BlockingCtx bctx = { entered, release, 0 };
        SimpleCtx cancelled_ctx = { NULL, 0, -1 };
        SimpleCtx reuse_ctx = { reuse_done, 0, -1 };

        HANDLE wa = pSHRegisterWaitForSingleObject(
            ev_a, blocking_cb, &bctx, INFINITE, NULL, 0);
        HANDLE wb = pSHRegisterWaitForSingleObject(
            ev_b, simple_cb, &cancelled_ctx, INFINITE, NULL, TPS_KEEPALIVE);
        CHECK(wa && wb);

        CHECK(SetEvent(ev_a));
        CHECK(WaitForSingleObject(entered, 5000) == WAIT_OBJECT_0);

        TermThreadCtx tctx = { pSHTerminateThreadPool, FALSE };
        HANDLE th = CreateThread(NULL, 0, term_worker, &tctx, 0, NULL);
        CHECK(th != NULL);

        BOOL saw_shutdown = FALSE;
        for (int i = 0; i < 200; ++i) {
            SetLastError(0);
            HANDLE r = pSHRegisterWaitForSingleObject(
                probe_ev, noop_cb, NULL, INFINITE, NULL, 0);
            if (!r && GetLastError() == ERROR_SHUTDOWN_IN_PROGRESS) {
                saw_shutdown = TRUE;
                break;
            }
            if (r) {
                pSHUnregisterWait(r);
            }
            Sleep(5);
        }
        CHECK(saw_shutdown);

        SetLastError(0);
        CHECK(pSHUnregisterWait(wb) == FALSE);
        CHECK(GetLastError() == ERROR_SHUTDOWN_IN_PROGRESS);
        CHECK(pSHTerminateThreadPool() == TRUE);

        CHECK(SetEvent(release));
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CHECK(tctx.result == TRUE);
        CHECK(bctx.finished == 1);

        SetLastError(0);
        CHECK(pSHUnregisterWait(wb) == FALSE);
        CHECK(GetLastError() == ERROR_OBJECT_NOT_FOUND);

        CHECK(SetEvent(ev_b));
        Sleep(30);
        CHECK(cancelled_ctx.calls == 0);

        // Pool reinitializes lazily after SHTerminateThreadPool.
        CHECK(SetEvent(reuse_ev));
        HANDLE wr = pSHRegisterWaitForSingleObject(
            reuse_ev, simple_cb, &reuse_ctx, 0, NULL, 0);
        CHECK(wr != NULL);
        CHECK(WaitForSingleObject(reuse_done, 5000) == WAIT_OBJECT_0);
        CHECK(reuse_ctx.calls == 1 && reuse_ctx.timed_out == 0);

        CHECK(pSHTerminateThreadPool() == TRUE);

        CHECK(CloseHandle(th));
        CHECK(CloseHandle(ev_a));
        CHECK(CloseHandle(ev_b));
        CHECK(CloseHandle(probe_ev));
        CHECK(CloseHandle(entered));
        CHECK(CloseHandle(release));
        CHECK(CloseHandle(reuse_ev));
        CHECK(CloseHandle(reuse_done));
    }

    puts("PASS zero_pool75");
    return 0;
}
