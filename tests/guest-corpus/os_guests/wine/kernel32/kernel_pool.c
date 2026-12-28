// Exercises custom guest workers and the PE32+ stack defaults.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(name, ret, ...)                                                \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(k32, #name); \
    CHECK(p##name != NULL)

typedef void(WINAPI *work_callback)(void *, void *, void *);
static BOOL(WINAPI *may_run_long)(void *);
static void(WINAPI *disassociate)(void *);
static void(WINAPI *on_return)(void *, HANDLE);

struct state {
    HANDLE entered, gate, done;
    void *expected;
    BOOL first, second;
    DWORD err, waited;
    void *seen_instance;
    LONG finalized;
};

static void WINAPI callback(void *instance, void *opaque, void *work) {
    struct state *ctx = opaque;
    if (!instance || !work || ctx->expected != work)
        return;
    ctx->seen_instance = instance;
    ctx->first = may_run_long(instance);
    ctx->err = GetLastError();
    ctx->second = may_run_long(instance);
    on_return(instance, ctx->done);
    disassociate(instance);
    disassociate(instance);
    SetEvent(ctx->entered);
    ctx->waited = WaitForSingleObject(ctx->gate, 5000);
}

static void WINAPI finalize(void *instance, void *opaque) {
    struct state *ctx = opaque;
    if (instance == ctx->seen_instance && ctx->waited == WAIT_OBJECT_0 &&
        WaitForSingleObject(ctx->done, 0) == WAIT_TIMEOUT && may_run_long(instance))
        ctx->finalized++;
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    CHECK(k32);
    BIND(CreateThreadpool, void *, void *);
    BIND(CloseThreadpool, void, void *);
    BIND(SetThreadpoolThreadMinimum, BOOL, void *, DWORD);
    BIND(SetThreadpoolThreadMaximum, void, void *, DWORD);
    BIND(QueryThreadpoolStackInformation, BOOL, void *, SIZE_T *);
    BIND(SetThreadpoolStackInformation, BOOL, void *, const SIZE_T *);
    BIND(CreateThreadpoolWork, void *, work_callback, void *, void *);
    BIND(SubmitThreadpoolWork, void, void *);
    BIND(WaitForThreadpoolWorkCallbacks, void, void *, BOOL);
    BIND(CreateThreadpoolCleanupGroup, void *, void);
    BIND(CloseThreadpoolCleanupGroupMembers, void, void *, BOOL, void *);
    BIND(CloseThreadpoolCleanupGroup, void, void *);
    may_run_long = (void *)GetProcAddress(k32, "CallbackMayRunLong");
    disassociate = (void *)GetProcAddress(k32, "DisassociateCurrentThreadFromCallback");
    on_return = (void *)GetProcAddress(k32, "SetEventWhenCallbackReturns");
    CHECK(may_run_long && disassociate && on_return);
    void *pool = pCreateThreadpool(NULL);
    CHECK(pool);
    SIZE_T info[2] = {0};
    CHECK(pQueryThreadpoolStackInformation(pool, info));
    BYTE *exe = (BYTE *)GetModuleHandleW(NULL);
    const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)exe;
    CHECK(dos && dos->e_magic == IMAGE_DOS_SIGNATURE);
    const IMAGE_NT_HEADERS64 *nt = (const IMAGE_NT_HEADERS64 *)(exe + dos->e_lfanew);
    CHECK(nt->Signature == IMAGE_NT_SIGNATURE);
    CHECK(info[0] == nt->OptionalHeader.SizeOfStackReserve);
    CHECK(info[1] == nt->OptionalHeader.SizeOfStackCommit);
    BYTE packed[18];
    memset(packed, 0xa5, sizeof(packed));
    SIZE_T request[2] = {1024 * 1024, 65536};
    memcpy(packed + 1, request, sizeof(request));
    CHECK(pSetThreadpoolStackInformation(pool, (SIZE_T *)(packed + 1)));
    memset(packed + 1, 0, 16);
    CHECK(pQueryThreadpoolStackInformation(pool, (SIZE_T *)(packed + 1)));
    CHECK(!memcmp(packed + 1, request, 16) && packed[0] == 0xa5 && packed[17] == 0xa5);
    CHECK(!pQueryThreadpoolStackInformation(pool, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    pSetThreadpoolThreadMaximum(pool, 1);
    CHECK(pSetThreadpoolThreadMinimum(pool, 1));
    void *group = pCreateThreadpoolCleanupGroup();
    CHECK(group);
    BYTE env[73] = {0};
    env[1] = 3;
    env[61] = 1;
    env[65] = 72;
    memcpy(env + 9, &pool, sizeof(pool));
    memcpy(env + 17, &group, sizeof(group));
    struct state ctx = {0};
    ctx.entered = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.gate = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.done = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ctx.entered && ctx.gate && ctx.done);
    void(WINAPI * finalizer)(void *, void *) = finalize;
    memcpy(env + 49, &finalizer, sizeof(finalizer));
    env[33] = 1;
    CHECK(!pCreateThreadpoolWork(callback, &ctx, env + 1));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    memcpy(env + 33, &k32, sizeof(k32));
    ctx.expected = pCreateThreadpoolWork(callback, &ctx, env + 1);
    CHECK(ctx.expected);
    pSubmitThreadpoolWork(ctx.expected);
    CHECK(WaitForSingleObject(ctx.entered, 5000) == WAIT_OBJECT_0);
    pWaitForThreadpoolWorkCallbacks(ctx.expected, FALSE);
    DWORD before = WaitForSingleObject(ctx.done, 0);
    CHECK(SetEvent(ctx.gate));
    pCloseThreadpoolCleanupGroupMembers(group, FALSE, NULL);
    CHECK(before == WAIT_TIMEOUT && ctx.waited == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ctx.done, 0) == WAIT_OBJECT_0);
    CHECK(!ctx.first && ctx.err == 565 && ctx.second && ctx.finalized == 1);
    CHECK(ResetEvent(ctx.done));
    env[57] = 1;
    ctx.expected = pCreateThreadpoolWork(callback, &ctx, env + 1);
    CHECK(ctx.expected);
    memset(env, 0, sizeof(env));
    pSubmitThreadpoolWork(ctx.expected);
    pCloseThreadpoolCleanupGroupMembers(group, FALSE, NULL);
    CHECK(ctx.first && ctx.second && ctx.finalized == 2);
    CHECK(WaitForSingleObject(ctx.done, 0) == WAIT_OBJECT_0);
    pCloseThreadpoolCleanupGroup(group);
    pCloseThreadpool(pool);
    CHECK(CloseHandle(ctx.entered) && CloseHandle(ctx.gate) && CloseHandle(ctx.done));
    puts("PASS kernel_pool");
    return 0;
}
