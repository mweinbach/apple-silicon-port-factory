#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

// Win64 RTL_RWLOCK from Wine 12.0-rc2 include/winternl.h.
typedef struct {
    RTL_CRITICAL_SECTION cs;
    HANDLE shared;
    UINT readers;
    HANDLE exclusive;
    UINT writers;
    INT active;
    HANDLE owner;
    DWORD flags;
    void *debug;
} Resource;
_Static_assert(sizeof(Resource) == 96, "RTL_RWLOCK");
_Static_assert(offsetof(Resource, active) == 68, "active");
_Static_assert(offsetof(Resource, owner) == 72, "owner");
typedef BYTE(WINAPI *Acquire)(Resource *, BYTE);
typedef void(WINAPI *Action)(Resource *);
struct Task {
    Resource *lock;
    HANDLE started, acquired, finish;
    Acquire take;
    Action release;
};

static DWORD WINAPI waiter(void *arg) {
    struct Task *task = arg;
    if (task->take(task->lock, FALSE))
        return 1;
    if (!SetEvent(task->started))
        return 2;
    if (!task->take(task->lock, TRUE))
        return 3;
    if (!SetEvent(task->acquired))
        return 4;
    if (WaitForSingleObject(task->finish, 10000) != WAIT_OBJECT_0)
        return 5;
    task->release(task->lock);
    return 0;
}

int main(void) {
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
#define NT(name) ((void *)GetProcAddress(nt, #name))
    Action init = NT(RtlInitializeResource);
    Action del = NT(RtlDeleteResource);
    Action release = NT(RtlReleaseResource);
    Action dump = NT(RtlDumpResource);
    Acquire shared = NT(RtlAcquireResourceShared);
    Acquire exclusive = NT(RtlAcquireResourceExclusive);
    CHECK(init && del && release && dump && shared && exclusive);
    Resource r;
    memset(&r, 0xca, sizeof(r));
    init(&r);
    CHECK(r.shared && r.exclusive && r.shared != r.exclusive);
    CHECK(WaitForSingleObject(r.shared, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(r.exclusive, 0) == WAIT_TIMEOUT);
    CHECK(!r.active && !r.writers && !r.readers && !r.owner);
    CHECK(shared(&r, FALSE) && shared(&r, FALSE) && !exclusive(&r, FALSE));
    CHECK(r.active == 2);
    release(&r);
    release(&r);
    CHECK(exclusive(&r, FALSE) && exclusive(&r, FALSE) && shared(&r, FALSE));
    CHECK(r.active == -3 && (DWORD)(uintptr_t)r.owner == GetCurrentThreadId());
    release(&r);
    release(&r);
    CHECK(r.active == -1);

    struct Task t = {&r,
                     CreateEventW(NULL, FALSE, FALSE, NULL),
                     CreateEventW(NULL, FALSE, FALSE, NULL),
                     CreateEventW(NULL, FALSE, FALSE, NULL),
                     shared,
                     release};
    CHECK(t.started && t.acquired && t.finish);
    HANDLE thread = CreateThread(NULL, 0, waiter, &t, 0, NULL);
    CHECK(thread && WaitForSingleObject(t.started, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(t.acquired, 0) == WAIT_TIMEOUT);
    release(&r);
    CHECK(WaitForSingleObject(t.acquired, 5000) == WAIT_OBJECT_0);
    CHECK(!exclusive(&r, FALSE) && shared(&r, FALSE));
    release(&r);
    CHECK(SetEvent(t.finish));
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD status = 0xffffffff;
    CHECK(GetExitCodeThread(thread, &status) && !status);
    CHECK(!r.active && !r.writers && !r.readers);
    CHECK(CloseHandle(t.finish) && CloseHandle(t.acquired) && CloseHandle(t.started));
    CHECK(CloseHandle(thread));
    del(&r);
    CHECK(FreeLibrary(nt));
    puts("PASS ntdll_resource");
    return 0;
}
