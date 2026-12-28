#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>

// ABI and event-based tests adapted from Wine 12.0-rc2
// dlls/msvcr120/tests/msvcr120.c, Copyright 2014 Yifu Wang for ESRI.
// SPDX-License-Identifier: LGPL-2.1-or-later
typedef struct Collection {
    void *parent;
    unsigned flags;
    void *token;
    void *owner;
    LONG count;
    LONG finished;
    uintptr_t exception;
    void *event;
} Collection;
typedef struct Chore Chore;
typedef void(__cdecl *Proc)(Chore *);
struct Chore {
    void *vt;
    Proc run;
    Collection *collection;
    Proc wrapper;
    void *extra[6];
    HANDLE ready;
    HANDLE release;
    DWORD invoked_on;
    int result;
};
typedef struct {
    volatile LONG *signals;
} Beacon;
_Static_assert(sizeof(Collection) == 56 && offsetof(Collection, finished) == 36, "collection layout");
_Static_assert(offsetof(Collection, exception) == 40 && offsetof(Collection, event) == 48,
               "completion fields");
_Static_assert(offsetof(Chore, run) == 8 && offsetof(Chore, collection) == 16, "chore prefix");
_Static_assert(offsetof(Chore, wrapper) == 24 && offsetof(Chore, ready) == 80, "chore layout");

typedef Collection *(__cdecl *Ctor)(Collection *, void *);
typedef void(__cdecl *Op)(Collection *);
typedef void(__cdecl *Schedule)(Collection *, Chore *);
typedef void(__cdecl *ScheduleAt)(Collection *, Chore *, void *);
typedef int(__cdecl *Wait)(Collection *, Chore *);
typedef uint8_t(__cdecl *Cancelling)(Collection *);
typedef uint8_t(__cdecl *Current)(void);
typedef Beacon *(__cdecl *CreateBeacon)(Beacon *);
typedef uint8_t(__cdecl *Confirm)(Beacon *);
typedef void(__cdecl *FreeBeacon)(Beacon *);
typedef void *(__cdecl *Context)(void);

static Ctor make;
static Op destroy, cancel, abort_group;
static Schedule enqueue;
static ScheduleAt enqueue_at;
static Wait join;
static Cancelling cancelling;
static Current current;
static CreateBeacon beacon;
static Confirm confirm;
static FreeBeacon release_beacon;
static Context context;
static Proc check;

static void __cdecl add(Chore *self) {
    self->invoked_on = GetCurrentThreadId();
    ++self->result;
}

static void __cdecl block(Chore *self) {
    Beacon a, b;
    int seen = self->collection && !cancelling(self->collection) && !current();
    self->invoked_on = GetCurrentThreadId();
    a.signals = b.signals = NULL;
    if (beacon(&a) != &a || beacon(&b) != &b || !a.signals || !b.signals) {
        self->result = -1;
        SetEvent(self->ready);
        return;
    }
    seen = seen && a.signals != b.signals && !*a.signals && !*b.signals;
    seen = seen && !confirm(&a) && *a.signals == -1;
    *a.signals = 0;
    SetEvent(self->ready);
    seen = seen && (WaitForSingleObject(self->release, 5000) == WAIT_OBJECT_0);
    seen = seen && current() && cancelling(self->collection);
    seen = seen && *a.signals == 1 && *b.signals == 1 && confirm(&a) && *a.signals == 1;
    release_beacon(&a);
    release_beacon(&b);
    self->result = seen;
}

static void __cdecl cancel_parent(Chore *child) {
    Beacon here;
    Collection *parent = (Collection *)child->extra[0];
    if (beacon(&here) != &here || !here.signals)
        return;
    int seen = !current() && *here.signals == 0;
    cancel(parent);
    seen = seen && current() && *here.signals == 1 && confirm(&here);
    release_beacon(&here);
    child->result = seen;
}

static void __cdecl nested(Chore *outer) {
    Chore child = {0};
    Collection local;
    child.run = cancel_parent;
    child.extra[0] = outer->extra[0];
    make(&local, NULL);
    int result = join(&local, &child);
    destroy(&local);
    int seen = result == 2 && child.result == 1 && current();

    // Starting a default child after its parent has been cancelled is
    // suppressed. An explicit no-token group is independent.
    child.run = add;
    child.result = 0;
    make(&local, NULL);
    result = join(&local, &child);
    destroy(&local);
    seen = seen && result == 2 && child.result == 0;
    make(&local, (void *)(uintptr_t)2);
    result = join(&local, &child);
    destroy(&local);
    outer->result = seen && result == 1 && child.result == 1;
}

static int exercise(const char *dll) {
    HMODULE h = LoadLibraryA(dll);
    CHECK(h);
    make = (Ctor)GetProcAddress(
        h, "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z");
    destroy = (Op)GetProcAddress(h, "??1_StructuredTaskCollection@details@Concurrency@@QEAA@XZ");
    cancel = (Op)GetProcAddress(h, "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ");
    abort_group = (Op)GetProcAddress(h, "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ");
    enqueue = (Schedule)GetProcAddress(
        h, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
    enqueue_at = (ScheduleAt)GetProcAddress(h, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@"
                                               "QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z");
    join = (Wait)GetProcAddress(h, "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_"
                                   "TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
    cancelling = (Cancelling)GetProcAddress(
        h, "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ");
    current = (Current)GetProcAddress(h, "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ");
    context = (Context)GetProcAddress(h, "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ");
    beacon = (CreateBeacon)GetProcAddress(h, "??0_Cancellation_beacon@details@Concurrency@@QEAA@XZ");
    confirm =
        (Confirm)GetProcAddress(h, "?_Confirm_cancel@_Cancellation_beacon@details@Concurrency@@QEAA_NXZ");
    release_beacon = (FreeBeacon)GetProcAddress(h, "??1_Cancellation_beacon@details@Concurrency@@QEAA@XZ");
    check = (Proc)GetProcAddress(h, "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ");
    CHECK(make && destroy && cancel && abort_group && enqueue && enqueue_at);
    CHECK(join && cancelling && context && current && beacon && confirm && release_beacon && check);

    void *ctx = context();
    DWORD tid = GetCurrentThreadId();
    Collection s;
    Chore main_work = {0}, work = {0};
    memset(&s, 0xcc, sizeof(s));
    CHECK(make(&s, NULL) == &s && s.flags == 0x1fffffff && s.finished == INT32_MIN);
    CHECK(!s.owner && !s.count && !s.token && !s.exception && ctx && !current());
    main_work.run = work.run = add;
    enqueue_at(&s, &work, NULL);
    int result = join(&s, &main_work);
    CHECK(result == 1 && main_work.invoked_on == tid && main_work.result == 1);
    CHECK(work.result == 1 && !work.collection && work.wrapper);
    CHECK(!s.finished && !s.count && s.owner == ctx);
    check(&work);
    destroy(&s);

    CHECK(make(&s, NULL) == &s);
    work.run = block;
    work.result = 0;
    work.ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    work.release = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(work.ready && work.release);
    Beacon outside;
    CHECK(beacon(&outside) == &outside && outside.signals && !*outside.signals);
    enqueue(&s, &work);
    DWORD started = WaitForSingleObject(work.ready, 5000);
    int header_ok = s.owner == ctx && s.count == 1 && work.collection == &s && work.wrapper;
    cancel(&s);
    cancel(&s);
    int outer_ok = !current() && cancelling(&s) && !*outside.signals;
    SetEvent(work.release);
    result = join(&s, NULL);
    release_beacon(&outside);
    CHECK(CloseHandle(work.ready));
    CHECK(CloseHandle(work.release));
    CHECK(started == WAIT_OBJECT_0 && header_ok && outer_ok);
    CHECK(result == 2 && work.result == 1 && work.invoked_on != tid);
    CHECK(!s.count && !s.finished && !work.collection && (s.exception & 2) && !current());
    destroy(&s);

    CHECK(make(&s, NULL) == &s);
    abort_group(&s);
    CHECK(cancelling(&s) && !s.count && !s.finished);
    destroy(&s);
    Chore parent = {0};
    parent.run = nested;
    parent.extra[0] = &s;
    CHECK(make(&s, NULL) == &s);
    Chore foreign = {0};
    foreign.collection = &s;
    check(&foreign);
    CHECK(!cancelling(&s) && foreign.collection == &s);
    CHECK(join(&s, &parent) == 2 && parent.result == 1 && !current());
    destroy(&s);

    // No callback or reference may escape for an unsupported guest token.
    uint64_t opaque_token[3] = {123, 456, 789};
    CHECK(make(&s, opaque_token) == &s && !s.token && cancelling(&s));
    main_work.result = 0;
    enqueue(&s, &main_work);
    CHECK(join(&s, &main_work) == 2 && !main_work.result && !main_work.collection);
    CHECK(opaque_token[0] == 123 && opaque_token[1] == 456 && opaque_token[2] == 789);
    destroy(&s);
    CHECK(FreeLibrary(h));
    return 0;
}
int main(void) {
    CHECK(!exercise("msvcr120.dll"));
    CHECK(!exercise("concrt140.dll"));
    puts("PASS legacy_tasks");
    return 0;
}
