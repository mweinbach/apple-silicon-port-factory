#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>

// The MSVC 14.16 public inline _ScheduleWithAutoInline takes one reference
// before calling a member of the embedded _TaskCollection. A completion
// releases that reference. The final guest release calls virtual slot 1.
typedef struct Async Async;
typedef struct Job Job;
typedef void(__cdecl *Release)(Async *);
typedef Async *(__cdecl *Dtor)(Async *, unsigned);
typedef struct Vtable {
    Dtor deleting;
    Release destroy;
} Vtable;
typedef struct Group {
    void *parent;
    unsigned flags;
    void *token, *context;
    LONG count, finished;
    uintptr_t exception;
    uintptr_t private_words[21];
    Release notify;
    Async *outer;
} Group;
struct Async {
    Vtable *vt;
    volatile LONG refs;
    Group group;
};
typedef struct Report {
    Async *outer;
    HANDLE ready, resume;
    DWORD thread;
    LONG calls, deleted, valid;
} Report;
typedef Job *(__cdecl *Delete)(Job *, unsigned);
typedef void(__cdecl *Work)(Job *);
struct Job {
    Delete *vt;
    Work run;
    Group *owner;
    Work wrapper;
    uint8_t runtime_owner, detached;
    Report *report;
};
_Static_assert(sizeof(Async) == 248 && offsetof(Async, refs) == 8 && offsetof(Async, group) == 16,
               "async Win64 layout");
_Static_assert(sizeof(Group) == 232 && offsetof(Group, notify) == 216 && offsetof(Group, outer) == 224,
               "completion ABI");
_Static_assert(offsetof(Job, runtime_owner) == 32 && offsetof(Job, report) == 40, "job ABI");

typedef Async *(__cdecl *Create)(void *);
typedef void(__cdecl *Cancel)(Group *);
typedef void(__cdecl *Schedule)(Group *, Job *);
typedef int(__cdecl *Wait)(Group *, Job *);
typedef uint8_t(__cdecl *Query)(Group *);
typedef uint8_t(__cdecl *Current)(void);
static Current current;
static Query cancelling;

static void __cdecl run(Job *job) {
    Report *r = job->report;
    ++r->calls;
    r->thread = GetCurrentThreadId();
    if (job->owner != &r->outer->group || r->outer->refs != 2 || current())
        r->valid = 0;
    if (r->ready) {
        SetEvent(r->ready);
        if (WaitForSingleObject(r->resume, 5000) != WAIT_OBJECT_0 || !current() || !cancelling(job->owner))
            r->valid = 0;
    }
}
static Job *__cdecl dispose(Job *job, unsigned flags) {
    Report *r = job->report;
    ++r->deleted;
    if (flags != 1 || job->owner || !job->wrapper || r->outer->refs != 2)
        r->valid = 0;
    if (!HeapFree(GetProcessHeap(), 0, job))
        r->valid = 0;
    return NULL;
}
static Delete job_vtable[] = {dispose};
static int release(Async *object) {
    LONG refs = InterlockedDecrement(&object->refs);
    if (refs == 0)
        object->vt->destroy(object);
    return refs;
}

typedef struct Nested {
    Report report;
    Job child;
    Schedule schedule;
} Nested;

static void __cdecl nested_child(Job *job) {
    Report *r = job->report;
    if (job->owner == &r->outer->group && !current())
        ++r->calls;
}

static void __cdecl nested_parent(Job *job) {
    Nested *n = (Nested *)job->report;
    Async *a = n->report.outer;
    // Drop the caller's reference. The active task now owns the only one.
    LONG remaining = InterlockedDecrement(&a->refs);
    LONG reserved = InterlockedIncrement(&a->refs);
    n->report.valid = (remaining == 1 && reserved == 2);
    n->schedule(&a->group, &n->child);
    // Return an extra reference to the waiting thread before publishing.
    InterlockedIncrement(&a->refs);
    SetEvent(n->report.ready);
}

int main(void) {
    HMODULE h = LoadLibraryA("concrt140.dll");
    CHECK(h);
    Create create = (Create)GetProcAddress(h, "?_NewCollection@_AsyncTaskCollection@details@Concurrency@@"
                                              "SAPEAV123@PEAV_CancellationTokenState@23@@Z");
    Release destroy =
        (Release)GetProcAddress(h, "?_Destroy@_AsyncTaskCollection@details@Concurrency@@EEAAXXZ");
    Schedule schedule = (Schedule)GetProcAddress(
        h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
    Wait wait = (Wait)GetProcAddress(h, "?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_"
                                        "TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
    Cancel cancel = (Cancel)GetProcAddress(h, "?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ");
    current = (Current)GetProcAddress(h, "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ");
    cancelling = (Query)GetProcAddress(h, "?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ");
    CHECK(create && destroy && schedule && wait && cancel && current && cancelling);
    Async *a = create(NULL);
    CHECK(a && !((uintptr_t)a & 7) && HeapSize(GetProcessHeap(), 0, a) == sizeof(*a));
    CHECK(a->vt && a->vt->deleting && a->vt->destroy && a->refs == 1);
    CHECK(a->group.outer == a && a->group.notify && !cancelling(&a->group));
    // An unmatched completion, foreign pointer, or premature destroy must
    // leave this reference and allocation intact.
    a->group.notify(a);
    destroy((Async *)((uint8_t *)a + 1));
    destroy(a);
    CHECK(a->refs == 1 && HeapSize(GetProcessHeap(), 0, a) == sizeof(*a));
    for (unsigned mode = 0; mode < 5; mode++) {
        Report r = {0};
        r.outer = a;
        r.valid = 1;
        if (mode == 4) {
            r.ready = CreateEventW(NULL, TRUE, FALSE, NULL);
            r.resume = CreateEventW(NULL, TRUE, FALSE, NULL);
            CHECK(r.ready && r.resume);
        }
        Job *job = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*job));
        CHECK(job);
        job->vt = job_vtable;
        job->run = run;
        job->runtime_owner = 1;
        job->report = &r;
        if (mode == 2 || mode == 3)
            cancel(&a->group);
        CHECK(InterlockedIncrement(&a->refs) == 2);
        DWORD ready = WAIT_OBJECT_0;
        int status;
        if (mode == 0 || mode == 2)
            status = wait(&a->group, job);
        else {
            schedule(&a->group, job);
            if (mode == 4) {
                ready = WaitForSingleObject(r.ready, 5000);
                cancel(&a->group);
                SetEvent(r.resume);
            }
            status = wait(&a->group, NULL);
        }
        if (r.ready) {
            CHECK(CloseHandle(r.ready));
            CHECK(CloseHandle(r.resume));
        }
        CHECK(status == (mode >= 2 ? 2 : 1) && !cancelling(&a->group) && !current());
        CHECK(a->refs == 1 && !a->group.count && ready == WAIT_OBJECT_0);
        CHECK(r.deleted == 1 && r.valid && r.calls == ((mode == 2 || mode == 3) ? 0 : 1));
        if (mode == 0)
            CHECK(r.thread == GetCurrentThreadId());
        if (mode == 4)
            CHECK(r.thread != GetCurrentThreadId());
    }
    CHECK(release(a) == 0);
    uint64_t token = 0x123456;
    a = create(&token);
    CHECK(a && a->refs == 1 && !a->group.token && cancelling(&a->group));
    CHECK(wait(&a->group, NULL) == 2 && cancelling(&a->group) && token == 0x123456);
    CHECK(release(a) == 0);
    a = create((void *)(uintptr_t)2);
    CHECK(a && !cancelling(&a->group) && a->group.token == (void *)(uintptr_t)2);
    CHECK(InterlockedDecrement(&a->refs) == 0);
    CHECK(a->vt->deleting(a, 1) == a);
    Nested nested = {0};
    nested.report.outer = create(NULL);
    nested.report.ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(nested.report.outer && nested.report.ready);
    nested.schedule = schedule;
    nested.child.run = nested_child;
    nested.child.report = &nested.report;
    Job first = {0};
    first.run = nested_parent;
    first.report = &nested.report;
    a = nested.report.outer;
    CHECK(InterlockedIncrement(&a->refs) == 2);
    schedule(&a->group, &first);
    CHECK(WaitForSingleObject(nested.report.ready, 5000) == WAIT_OBJECT_0);
    CHECK(wait(&a->group, NULL) == 1);
    CHECK(CloseHandle(nested.report.ready));
    CHECK(nested.report.valid && nested.report.calls == 1);
    CHECK(!first.owner && !nested.child.owner && a->refs == 1);
    CHECK(release(a) == 0);
    CHECK(FreeLibrary(h));
    puts("PASS legacy_async");
    return 0;
}
