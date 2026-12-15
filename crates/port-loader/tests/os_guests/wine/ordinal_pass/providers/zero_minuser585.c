// Bounded Win64 guest regression for Windows 11 26100 Minuser thread and
// base window (HBWND) lifecycle via dynamic win32u.dll exports.
#include "check.h"

#ifndef ERROR_INVALID_OPERATION
#define ERROR_INVALID_OPERATION 4317UL
#endif
#ifndef HANDLE_FLAG_PROTECT_FROM_CLOSE
#define HANDLE_FLAG_PROTECT_FROM_CLOSE 0x00000002UL
#endif
#ifndef EVENT_ALL_ACCESS
#define EVENT_ALL_ACCESS 0x001F0003UL
#endif
#ifndef EVENT_MODIFY_STATE
#define EVENT_MODIFY_STATE 0x0002UL
#endif
#ifndef CREATE_EVENT_MANUAL_RESET
#define CREATE_EVENT_MANUAL_RESET 0x00000001UL
#endif

typedef HANDLE HBWND;

typedef INT_PTR (WINAPI *nt_mit_init_minuser_thread_fn)(HANDLE hEvent);
typedef BOOL (WINAPI *nt_mit_uninit_minuser_thread_fn)(void);
typedef HBWND (WINAPI *nt_user_create_base_window_fn)(UINT_PTR id, DWORD extra, BOOL restricted);
typedef UINT_PTR (WINAPI *nt_user_get_minuser_id_fn)(HBWND hbwnd);
typedef DWORD (WINAPI *nt_user_get_window_tid_pid_fn)(HBWND hbwnd, DWORD *pid);
typedef UINT_PTR (WINAPI *nt_mit_minuser_window_destroyed_fn)(HBWND hbwnd);
typedef INT_PTR (WINAPI *nt_mit_minuser_window_created_fn)(UINT_PTR id, DWORD extra);

typedef struct {
    nt_mit_init_minuser_thread_fn init_minuser;
    nt_mit_uninit_minuser_thread_fn uninit_minuser;
    nt_user_create_base_window_fn create_base_window;
    nt_user_get_minuser_id_fn get_minuser_id;
    nt_user_get_window_tid_pid_fn get_window_tid_pid;
    nt_mit_minuser_window_destroyed_fn window_destroyed;
    nt_mit_minuser_window_created_fn legacy_create;
} minuser_api_t;

static const UINT_PTR kHighBitMask = (UINT_PTR)0xFFFFFFFF80000000ULL;
static const DWORD kWaitMs = 5000UL;

static int is_normal_hbwnd(HBWND h) {
    UINT_PTR raw = (UINT_PTR)h;
    return raw != 0 && (raw & kHighBitMask) == 0;
}

static int is_restricted_hbwnd(HBWND h) {
    UINT_PTR raw = (UINT_PTR)h;
    return raw != 0 && (raw & kHighBitMask) == kHighBitMask && (raw & (UINT_PTR)0x7FFFFFFFULL) != 0;
}

static int check_live_hbwnd(
    const minuser_api_t *api,
    HBWND h,
    UINT_PTR expected_id,
    DWORD expected_tid,
    DWORD expected_pid,
    DWORD err_sentinel
) {
    DWORD pid = 0xDEADBEEFUL;
    SetLastError(err_sentinel);
    if (api->get_minuser_id(h) != expected_id) return 0;
    if (GetLastError() != err_sentinel) return 0;
    if (api->get_window_tid_pid(h, &pid) != expected_tid) return 0;
    if (pid != expected_pid) return 0;
    if (api->get_window_tid_pid(h, NULL) != expected_tid) return 0;
    return 1;
}

static int check_stale_hbwnd(
    const minuser_api_t *api,
    HBWND h,
    DWORD err_sentinel,
    int check_destroy_invalid
) {
    DWORD pid = 0xCAFEBABEUL;
    SetLastError(err_sentinel);
    if (api->get_minuser_id(h) != 0) return 0;
    if (GetLastError() != err_sentinel) return 0;
    if (api->get_window_tid_pid(h, &pid) != 0) return 0;
    if (pid != 0xCAFEBABEUL) return 0;
    if (api->get_window_tid_pid(h, NULL) != 0) return 0;
    if (check_destroy_invalid) {
        SetLastError(0);
        if (api->window_destroyed(h) != 0) return 0;
        if (GetLastError() != ERROR_INVALID_HANDLE) return 0;
    }
    return 1;
}

typedef struct {
    const minuser_api_t *api;
    HBWND target_norm;
    UINT_PTR target_norm_id;
    HBWND target_reinit;
    UINT_PTR target_reinit_id;
    DWORD owner_tid;
    DWORD owner_pid;
} cross_thread_ctx_t;

static DWORD WINAPI cross_thread_proc(LPVOID param) {
    cross_thread_ctx_t *ctx = (cross_thread_ctx_t *)param;
    const minuser_api_t *api = ctx->api;
    DWORD self_tid = GetCurrentThreadId();
    CHECK(self_tid != 0 && self_tid != ctx->owner_tid);

    // Uninitialized foreign thread can read base windows, but cannot destroy.
    CHECK(check_live_hbwnd(api, ctx->target_norm, ctx->target_norm_id, ctx->owner_tid, ctx->owner_pid, 0x5861UL));
    CHECK(check_live_hbwnd(api, ctx->target_reinit, ctx->target_reinit_id, ctx->owner_tid, ctx->owner_pid, 0x5862UL));
    SetLastError(0);
    CHECK(api->window_destroyed(ctx->target_norm) == 0);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);

    // Initialize Minuser on this foreign thread; cross-thread read still works,
    // while cross-thread destroy must fail with ERROR_ACCESS_DENIED (5).
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(api->init_minuser(ev) == 1);
    CHECK(api->legacy_create(0x13579, 32) == 1);
    CHECK(!api->window_destroyed((HBWND)(UINT_PTR)0x13579));
    DWORD flags = 0;
    CHECK(GetHandleInformation(ev, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0);
    CHECK(!CloseHandle(ev));

    CHECK(check_live_hbwnd(api, ctx->target_norm, ctx->target_norm_id, ctx->owner_tid, ctx->owner_pid, 0x5863UL));
    SetLastError(0);
    CHECK(api->window_destroyed(ctx->target_norm) == 0);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(api->window_destroyed(ctx->target_reinit) == 0);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Foreign thread can still create and destroy its own base window cleanly.
    const UINT_PTR own_id = (UINT_PTR)0x55AA33CC11229988ULL;
    HBWND own_h = api->create_base_window(own_id, 0, TRUE);
    CHECK(is_restricted_hbwnd(own_h));
    CHECK(check_live_hbwnd(api, own_h, own_id, self_tid, ctx->owner_pid, 0x5864UL));
    CHECK(api->window_destroyed(own_h) == own_id);
    CHECK(check_stale_hbwnd(api, own_h, 0x5865UL, 1));

    CHECK(api->uninit_minuser() != FALSE);
    flags = 0;
    CHECK(GetHandleInformation(ev, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
    CHECK(CloseHandle(ev));
    return 0;
}

typedef struct {
    const minuser_api_t *api;
    HANDLE ev_init;
    HANDLE ready;
    HANDLE go;
    int uninit_before_exit;
    DWORD worker_tid;
    HBWND h_norm;
    HBWND h_restr;
    UINT_PTR id_norm;
    UINT_PTR id_restr;
} owner_exit_ctx_t;

static DWORD WINAPI owner_exit_proc(LPVOID param) {
    owner_exit_ctx_t *ctx = (owner_exit_ctx_t *)param;
    const minuser_api_t *api = ctx->api;
    DWORD self_pid = GetCurrentProcessId();
    ctx->worker_tid = GetCurrentThreadId();
    CHECK(ctx->worker_tid != 0);

    CHECK(api->init_minuser(ctx->ev_init) == 1);
    DWORD flags = 0;
    CHECK(GetHandleInformation(ctx->ev_init, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0);
    CHECK(!CloseHandle(ctx->ev_init));

    ctx->h_norm = api->create_base_window(ctx->id_norm, 0, FALSE);
    CHECK(is_normal_hbwnd(ctx->h_norm));
    ctx->h_restr = api->create_base_window(ctx->id_restr, 8, TRUE);
    CHECK(is_restricted_hbwnd(ctx->h_restr));
    CHECK(ctx->h_norm != ctx->h_restr);

    CHECK(check_live_hbwnd(api, ctx->h_norm, ctx->id_norm, ctx->worker_tid, self_pid, 0x5870UL));
    CHECK(check_live_hbwnd(api, ctx->h_restr, ctx->id_restr, ctx->worker_tid, self_pid, 0x5871UL));

    if (ctx->uninit_before_exit == 1) {
        CHECK(api->uninit_minuser() != FALSE);
        flags = 0;
        CHECK(GetHandleInformation(ctx->ev_init, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
        CHECK(CloseHandle(ctx->ev_init));
        ctx->ev_init = NULL;
        // Uninit must leave this thread's base windows intact until thread exit.
        CHECK(check_live_hbwnd(api, ctx->h_norm, ctx->id_norm, ctx->worker_tid, self_pid, 0x5872UL));
        CHECK(check_live_hbwnd(api, ctx->h_restr, ctx->id_restr, ctx->worker_tid, self_pid, 0x5873UL));
    }

    CHECK(SetEvent(ctx->ready));
    if (ctx->uninit_before_exit == 3) {
        const ULONGLONG until = GetTickCount64() + kWaitMs;
        while (GetTickCount64() < until) YieldProcessor();
        return 1;
    }
    CHECK(WaitForSingleObject(ctx->go, kWaitMs) == WAIT_OBJECT_0);
    if (ctx->uninit_before_exit == 2) {
        TerminateThread(GetCurrentThread(), 585);
        return 1;
    }
    // Deliberately exit without calling NtMITMinuserWindowDestroyed.
    return 0;
}

static int run_owner_exit_case(
    const minuser_api_t *api,
    DWORD main_tid,
    DWORD self_pid,
    int uninit_before_exit,
    UINT_PTR id_norm,
    UINT_PTR id_restr
) {
    owner_exit_ctx_t ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.api = api;
    ctx.ev_init = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.go = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.uninit_before_exit = uninit_before_exit;
    ctx.id_norm = id_norm;
    ctx.id_restr = id_restr;
    CHECK(ctx.ev_init != NULL && ctx.ready != NULL && ctx.go != NULL);

    HANDLE thread = CreateThread(NULL, 0, owner_exit_proc, &ctx, 0, NULL);
    CHECK(thread != NULL);

    HANDLE waits[2] = { ctx.ready, thread };
    CHECK(WaitForMultipleObjects(2, waits, FALSE, kWaitMs) == WAIT_OBJECT_0);
    CHECK(ctx.worker_tid != 0 && ctx.worker_tid != main_tid);

    // Cross-thread read succeeds while owner thread is alive, and main
    // (initialized) cannot destroy the worker's handles (ERROR_ACCESS_DENIED).
    CHECK(check_live_hbwnd(api, ctx.h_norm, id_norm, ctx.worker_tid, self_pid, 0x5880UL));
    CHECK(check_live_hbwnd(api, ctx.h_restr, id_restr, ctx.worker_tid, self_pid, 0x5881UL));

    SetLastError(0);
    CHECK(api->window_destroyed(ctx.h_norm) == 0 && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(api->window_destroyed(ctx.h_restr) == 0 && GetLastError() == ERROR_ACCESS_DENIED);

    if (uninit_before_exit == 3) {
        CHECK(!SetHandleInformation(ctx.ev_init, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0));
        CHECK(!CloseHandle(ctx.ev_init));
        CHECK(TerminateThread(thread, 585));
    } else {
        CHECK(SetEvent(ctx.go));
    }
    CHECK(WaitForSingleObject(thread, kWaitMs) == WAIT_OBJECT_0);
    DWORD exit_code = 1;
    CHECK(GetExitCodeThread(thread, &exit_code) && exit_code == (uninit_before_exit >= 2 ? 585 : 0));
    CHECK(CloseHandle(thread));
    CHECK(CloseHandle(ctx.ready));
    CHECK(CloseHandle(ctx.go));

    // Owner thread exit must invalidate all base windows owned by that thread.
    CHECK(check_stale_hbwnd(api, ctx.h_norm, 0x5882UL, 1));
    CHECK(check_stale_hbwnd(api, ctx.h_restr, 0x5883UL, 1));

    // If the worker exited while still initialized, thread teardown must clear
    // handle protection on its event without closing the caller-owned handle.
    if (ctx.ev_init != NULL) {
        DWORD flags = 0;
        CHECK(GetHandleInformation(ctx.ev_init, &flags));
        CHECK((flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
        CHECK(CloseHandle(ctx.ev_init));
    }
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);

    minuser_api_t api;
    api.init_minuser = (nt_mit_init_minuser_thread_fn)(void *)GetProcAddress(
        win32u, "NtMITInitMinuserThread");
    api.uninit_minuser = (nt_mit_uninit_minuser_thread_fn)(void *)GetProcAddress(
        win32u, "NtMITUninitMinuserThread");
    api.create_base_window = (nt_user_create_base_window_fn)(void *)GetProcAddress(
        win32u, "NtUserCreateBaseWindow");
    api.get_minuser_id = (nt_user_get_minuser_id_fn)(void *)GetProcAddress(
        win32u, "NtUserGetMinuserIdForBaseWindow");
    api.get_window_tid_pid = (nt_user_get_window_tid_pid_fn)(void *)GetProcAddress(
        win32u, "NtUserGetWindowThreadProcessId");
    api.window_destroyed = (nt_mit_minuser_window_destroyed_fn)(void *)GetProcAddress(
        win32u, "NtMITMinuserWindowDestroyed");
    api.legacy_create = (nt_mit_minuser_window_created_fn)(void *)GetProcAddress(
        win32u, "NtMITMinuserWindowCreated");
    CHECK(api.legacy_create != NULL);
    CHECK(api.init_minuser != NULL);
    CHECK(api.uninit_minuser != NULL);
    CHECK(api.create_base_window != NULL);
    CHECK(api.get_minuser_id != NULL);
    CHECK(api.get_window_tid_pid != NULL);
    CHECK(api.window_destroyed != NULL);

    DWORD main_tid = GetCurrentThreadId();
    DWORD self_pid = GetCurrentProcessId();
    HANDLE self_proc = GetCurrentProcess();
    CHECK(main_tid != 0 && self_pid != 0);

    // 1. Uninitialized thread baseline.
    CHECK(api.uninit_minuser() == FALSE);
    CHECK(!api.legacy_create(0x13579, 8));
    SetLastError(0);
    CHECK(api.create_base_window(0x1001, 0, FALSE) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);
    SetLastError(0);
    CHECK(api.window_destroyed(NULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);

    CHECK(check_stale_hbwnd(&api, NULL, 0x5851UL, 0));
    CHECK(check_stale_hbwnd(&api, (HBWND)(UINT_PTR)0x12345678ULL, 0x5852UL, 0));

    // 2. NtMITInitMinuserThread requires a real full-access event handle.
    CHECK(api.init_minuser(NULL) == 0);
    CHECK(api.init_minuser((HANDLE)(ULONG_PTR)0x0000DEADULL) == 0);

    HANDLE mtx = CreateMutexW(NULL, FALSE, NULL);
    CHECK(mtx != NULL);
    CHECK(api.init_minuser(mtx) == 0);
    DWORD flags = 0;
    CHECK(GetHandleInformation(mtx, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
    CHECK(CloseHandle(mtx));

    HANDLE ev_src = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev_src != NULL);

    const DWORD reduced_masks[] = {
        SYNCHRONIZE,
        EVENT_MODIFY_STATE | SYNCHRONIZE,
        EVENT_ALL_ACCESS & ~(DWORD)EVENT_MODIFY_STATE,
        EVENT_ALL_ACCESS & ~(DWORD)DELETE,
    };
    for (size_t i = 0; i < sizeof(reduced_masks) / sizeof(reduced_masks[0]); ++i) {
        HANDLE dup = NULL;
        CHECK(DuplicateHandle(self_proc, ev_src, self_proc, &dup, reduced_masks[i], FALSE, 0));
        CHECK(dup != NULL);
        CHECK(api.init_minuser(dup) == 0);
        flags = 0;
        CHECK(GetHandleInformation(dup, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
        CHECK(CloseHandle(dup));
    }

    HANDLE partial_ex = CreateEventExW(
        NULL, NULL, CREATE_EVENT_MANUAL_RESET, EVENT_MODIFY_STATE | SYNCHRONIZE);
    CHECK(partial_ex != NULL);
    CHECK(api.init_minuser(partial_ex) == 0);
    flags = 0;
    CHECK(GetHandleInformation(partial_ex, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
    CHECK(CloseHandle(partial_ex));

    CHECK(CloseHandle(ev_src));

    // Failed init attempts must leave the thread uninitialized.
    CHECK(api.uninit_minuser() == FALSE);
    SetLastError(0);
    CHECK(api.create_base_window(0x1002, 0, FALSE) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);

    // 3. Successful init protects the event from close and is idempotent (1).
    HANDLE ev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev1 != NULL);
    CHECK(api.init_minuser(ev1) == 1);
    flags = 0;
    CHECK(GetHandleInformation(ev1, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0);
    CHECK(!CloseHandle(ev1));
    flags = 0;
    CHECK(GetHandleInformation(ev1, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0);

    CHECK(api.init_minuser(ev1) == 1);
    HANDLE ev_other = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev_other != NULL);
    CHECK(api.init_minuser(ev_other) == 1);
    flags = 0;
    CHECK(GetHandleInformation(ev1, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0);
    CHECK(!CloseHandle(ev1));
    flags = 0;
    CHECK(GetHandleInformation(ev_other, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
    CHECK(CloseHandle(ev_other));
    typedef HANDLE (WINAPI *get_event_fn)(DWORD);
    get_event_fn get_event = (get_event_fn)(void *)GetProcAddress(win32u, "NtUserGetInputEvent");
    CHECK(get_event && get_event(QS_POSTMESSAGE) == ev1);
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_TIMEOUT);
    CHECK(PostThreadMessageW(main_tid, WM_APP + 585, 0, 0));
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_OBJECT_0);
    MSG msg;
    CHECK(PeekMessageW(&msg, NULL, WM_APP + 585, WM_APP + 585, PM_REMOVE));
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_OBJECT_0);
    CHECK(get_event(QS_POSTMESSAGE) == ev1);
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_TIMEOUT);

    // 4. Parameter and handle validation on an initialized thread.
    SetLastError(0);
    CHECK(api.create_base_window(0, 0, FALSE) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(api.create_base_window(0, 16, TRUE) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(api.window_destroyed(NULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    SetLastError(0);
    CHECK(api.window_destroyed((HBWND)(UINT_PTR)0x12345678ULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // 5. Base window creation: full 64-bit IDs (including low-32-zero IDs),
    // normal vs restricted (sign-extended bit 31) handles.
    const UINT_PTR id_norm = (UINT_PTR)0xFEDCBA9876543210ULL;
    const UINT_PTR id_hi_only = (UINT_PTR)0x8000000000000000ULL;
    const UINT_PTR id_restr1 = (UINT_PTR)0x1122334455667788ULL;
    const UINT_PTR id_restr2 = (UINT_PTR)0x0000000100000000ULL;

    HBWND h_norm = api.create_base_window(id_norm, 0, FALSE);
    HBWND h_hi = api.create_base_window(id_hi_only, 16, FALSE);
    HBWND h_restr1 = api.create_base_window(id_restr1, 0, TRUE);
    HBWND h_restr2 = api.create_base_window(id_restr2, 8, (BOOL)2);

    CHECK(is_normal_hbwnd(h_norm));
    CHECK(is_normal_hbwnd(h_hi));
    CHECK(is_restricted_hbwnd(h_restr1));
    CHECK(is_restricted_hbwnd(h_restr2));
    CHECK(h_norm != h_hi && h_norm != h_restr1 && h_norm != h_restr2);
    CHECK(h_hi != h_restr1 && h_hi != h_restr2 && h_restr1 != h_restr2);

    CHECK(check_live_hbwnd(&api, h_norm, id_norm, main_tid, self_pid, 0x5853UL));
    CHECK(check_live_hbwnd(&api, h_hi, id_hi_only, main_tid, self_pid, 0x5854UL));
    CHECK(check_live_hbwnd(&api, h_restr1, id_restr1, main_tid, self_pid, 0x5855UL));
    CHECK(check_live_hbwnd(&api, h_restr2, id_restr2, main_tid, self_pid, 0x5856UL));

    // Destroy two handles and verify stale behavior and handle uniqueness.
    CHECK(api.window_destroyed(h_hi) == id_hi_only);
    CHECK(!api.legacy_create((UINT_PTR)h_hi, 4));
    CHECK(api.window_destroyed(h_restr2) == id_restr2);
    CHECK(check_stale_hbwnd(&api, h_hi, 0x5857UL, 1));
    CHECK(check_stale_hbwnd(&api, h_restr2, 0x5858UL, 1));

    const UINT_PTR id_fresh = (UINT_PTR)0x0102030405060708ULL;
    HBWND h_fresh = api.create_base_window(id_fresh, 0, FALSE);
    CHECK(is_normal_hbwnd(h_fresh) && h_fresh != h_hi && h_fresh != h_norm);
    CHECK(check_stale_hbwnd(&api, h_hi, 0x5859UL, 1));
    CHECK(api.window_destroyed(h_fresh) == id_fresh);
    CHECK(check_stale_hbwnd(&api, h_fresh, 0x585AUL, 1));

    // 6. Uninit clears protection without closing ev1 and leaves live handles intact.
    CHECK(api.uninit_minuser() != FALSE);
    CHECK(api.uninit_minuser() == FALSE);

    flags = 0;
    CHECK(GetHandleInformation(ev1, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
    CHECK(SetEvent(ev1));
    CHECK(ResetEvent(ev1));
    CHECK(CloseHandle(ev1));
    CHECK(!GetHandleInformation(ev1, &flags));

    CHECK(check_live_hbwnd(&api, h_norm, id_norm, main_tid, self_pid, 0x585BUL));
    CHECK(check_live_hbwnd(&api, h_restr1, id_restr1, main_tid, self_pid, 0x585CUL));

    SetLastError(0);
    CHECK(api.create_base_window(0x9999, 0, FALSE) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);
    SetLastError(0);
    CHECK(api.window_destroyed(h_norm) == 0);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);
    // Failed destroy while uninitialized must not harm h_norm.
    CHECK(check_live_hbwnd(&api, h_norm, id_norm, main_tid, self_pid, 0x585DUL));

    // 7. Reinit with a new full event restores create/destroy including pre-uninit handles.
    HANDLE ev2 = CreateEventExW(NULL, NULL, CREATE_EVENT_MANUAL_RESET, EVENT_ALL_ACCESS);
    CHECK(ev2 != NULL);
    CHECK(api.init_minuser(ev2) == 1);
    // 19041: registrations are unique per process, deletion is by ID
    // and returns BOOL. They must never look like 26100 HBWNDs.
    DWORD before = GetGuiResources(self_proc, GR_USEROBJECTS);
    CHECK(api.legacy_create(0x13579, 8) == 1);
    CHECK(api.legacy_create(0x13579, 0) == 1);
    CHECK(GetGuiResources(self_proc, GR_USEROBJECTS) == before + 1);
    CHECK(!api.get_minuser_id((HBWND)(UINT_PTR)0x13579));
    CHECK(!api.legacy_create((UINT_PTR)h_norm, 0));
    CHECK(!api.get_window_tid_pid(h_norm, (DWORD *)(UINT_PTR)1));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
    flags = 0;
    CHECK(GetHandleInformation(ev2, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0);
    CHECK(!CloseHandle(ev2));

    const UINT_PTR id_reinit = (UINT_PTR)0xCAFEBABE12345678ULL;
    HBWND h_reinit = api.create_base_window(id_reinit, 0, FALSE);
    CHECK(is_normal_hbwnd(h_reinit) && h_reinit != h_norm && h_reinit != h_restr1);
    CHECK(check_live_hbwnd(&api, h_reinit, id_reinit, main_tid, self_pid, 0x585EUL));

    CHECK(api.window_destroyed(h_restr1) == id_restr1);
    CHECK(check_stale_hbwnd(&api, h_restr1, 0x585FUL, 1));

    // 8. Cross-thread read succeeds, cross-thread destroy fails (4317 uninit / 5 init).
    cross_thread_ctx_t cross_ctx;
    cross_ctx.api = &api;
    cross_ctx.target_norm = h_norm;
    cross_ctx.target_norm_id = id_norm;
    cross_ctx.target_reinit = h_reinit;
    cross_ctx.target_reinit_id = id_reinit;
    cross_ctx.owner_tid = main_tid;
    cross_ctx.owner_pid = self_pid;

    HANDLE cross_thread = CreateThread(NULL, 0, cross_thread_proc, &cross_ctx, 0, NULL);
    CHECK(cross_thread != NULL);
    CHECK(WaitForSingleObject(cross_thread, kWaitMs) == WAIT_OBJECT_0);
    DWORD cross_exit = 1;
    CHECK(GetExitCodeThread(cross_thread, &cross_exit) && cross_exit == 0);
    CHECK(CloseHandle(cross_thread));
    CHECK(api.window_destroyed((HBWND)(UINT_PTR)0x13579) == 1);
    CHECK(!api.window_destroyed((HBWND)(UINT_PTR)0x13579));

    CHECK(check_live_hbwnd(&api, h_norm, id_norm, main_tid, self_pid, 0x5866UL));
    CHECK(check_live_hbwnd(&api, h_reinit, id_reinit, main_tid, self_pid, 0x5867UL));

    // 9. Owner thread exit tears down base windows both while initialized and post-uninit.
    CHECK(run_owner_exit_case(
        &api, main_tid, self_pid, 0,
        (UINT_PTR)0xAABBCCDDEEFF0011ULL,
        (UINT_PTR)0x9988776655443322ULL) == 0);
    CHECK(run_owner_exit_case(
        &api, main_tid, self_pid, 1,
        (UINT_PTR)0x7766554433221100ULL,
        (UINT_PTR)0x8000000000000001ULL) == 0);
    CHECK(run_owner_exit_case(&api, main_tid, self_pid, 2, 0x585, 0x586) == 0);
    CHECK(run_owner_exit_case(&api, main_tid, self_pid, 3, 0x587, 0x588) == 0);

    // 10. Final teardown on main thread.
    CHECK(api.window_destroyed(h_norm) == id_norm);
    CHECK(api.window_destroyed(h_reinit) == id_reinit);
    CHECK(check_stale_hbwnd(&api, h_norm, 0x5890UL, 1));
    CHECK(check_stale_hbwnd(&api, h_reinit, 0x5891UL, 1));

    CHECK(api.uninit_minuser() != FALSE);
    CHECK(api.uninit_minuser() == FALSE);
    flags = 0;
    CHECK(GetHandleInformation(ev2, &flags) && (flags & HANDLE_FLAG_PROTECT_FROM_CLOSE) == 0);
    CHECK(CloseHandle(ev2));

    puts("PASS zero_minuser585");
    return 0;
}
