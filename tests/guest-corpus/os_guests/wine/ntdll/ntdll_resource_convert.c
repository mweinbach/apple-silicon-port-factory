#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

// Win64 RTL_RESOURCE. The conversion signatures follow phnt ntrtl.h.
typedef struct {
    RTL_CRITICAL_SECTION cs;
    HANDLE shared;
    ULONG readers;
    HANDLE exclusive;
    ULONG writers;
    LONG active;
    HANDLE owner;
    ULONG flags;
    void *debug;
} Resource;
_Static_assert(sizeof(Resource) == 96, "RTL_RESOURCE");
_Static_assert(offsetof(Resource, active) == 68, "ActiveCount");
_Static_assert(offsetof(Resource, owner) == 72, "ExclusiveOwnerThread");

typedef BOOLEAN(NTAPI *Acquire)(Resource *, BOOLEAN);
typedef void(NTAPI *Action)(Resource *);
struct Task {
    Resource *lock;
    HANDLE acquired, finish;
    Acquire take;
    Action upgrade, release;
};

static DWORD WINAPI upgrader(void *arg) {
    struct Task *task = arg;
    Resource *r = task->lock;
    if (!task->take(r, TRUE))
        return 1;
    task->upgrade(r);
    if (r->active != -1 || (DWORD)(uintptr_t)r->owner != GetCurrentThreadId())
        return 2;
    if (!task->take(r, FALSE) || r->active != -2)
        return 3;
    task->release(r);
    if (r->active != -1 || !SetEvent(task->acquired))
        return 4;
    if (WaitForSingleObject(task->finish, 10000) != WAIT_OBJECT_0)
        return 5;
    task->release(r);
    return 0;
}

static BOOL queued(Resource *r, ULONG readers, ULONG writers) {
    for (unsigned i = 0; i < 3000; ++i) {
        EnterCriticalSection(&r->cs);
        BOOL ready = r->readers == readers && r->writers == writers;
        LeaveCriticalSection(&r->cs);
        if (ready)
            return TRUE;
        Sleep(1);
    }
    return FALSE;
}

int main(void) {
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
#define NT(name) ((void *)GetProcAddress(nt, #name))
    Action init = NT(RtlInitializeResource);
    Action del = NT(RtlDeleteResource);
    Action release = NT(RtlReleaseResource);
    Action upgrade = NT(RtlConvertSharedToExclusive);
    Action downgrade = NT(RtlConvertExclusiveToShared);
    Acquire shared = NT(RtlAcquireResourceShared);
    Acquire exclusive = NT(RtlAcquireResourceExclusive);
    CHECK(init && del && release && upgrade && downgrade && shared && exclusive);
    Resource r;
    memset(&r, 0xcd, sizeof(r));
    init(&r);
    CHECK(shared(&r, FALSE));
    upgrade(&r);
    CHECK(r.active == -1 && (DWORD)(uintptr_t)r.owner == GetCurrentThreadId());
    struct Task t = {&r,
                     CreateEventW(NULL, FALSE, FALSE, NULL),
                     CreateEventW(NULL, FALSE, FALSE, NULL),
                     shared,
                     upgrade,
                     release};
    CHECK(t.acquired && t.finish);
    HANDLE workers[2];
    for (int i = 0; i < 2; ++i) {
        workers[i] = CreateThread(NULL, 0, upgrader, &t, 0, NULL);
        CHECK(workers[i]);
    }
    CHECK(queued(&r, 2, 0));
    downgrade(&r);
    CHECK(queued(&r, 0, 2));
    CHECK(r.active == 1 && !r.owner && !exclusive(&r, FALSE));
    release(&r);
    for (int i = 0; i < 2; ++i) {
        CHECK(WaitForSingleObject(t.acquired, 5000) == WAIT_OBJECT_0);
        CHECK(r.active == -1 && (DWORD)(uintptr_t)r.owner != GetCurrentThreadId());
        CHECK(!shared(&r, FALSE) && !exclusive(&r, FALSE));
        CHECK(SetEvent(t.finish));
    }
    for (int i = 0; i < 2; ++i) {
        CHECK(WaitForSingleObject(workers[i], 5000) == WAIT_OBJECT_0);
        DWORD status = 0xffffffff;
        CHECK(GetExitCodeThread(workers[i], &status) && !status);
        CHECK(CloseHandle(workers[i]));
    }
    CHECK(!r.active && !r.owner && !r.readers && !r.writers);
    CHECK(CloseHandle(t.acquired) && CloseHandle(t.finish));
    del(&r);
    CHECK(FreeLibrary(nt));
    puts("PASS ntdll_resource_convert");
    return 0;
}
