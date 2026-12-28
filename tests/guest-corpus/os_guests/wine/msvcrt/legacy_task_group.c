#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>

// ConCRT140 _TaskCollection is the unstructured, reusable task_group.
typedef struct Group {
    void *parent;
    unsigned flags;
    void *token, *context;
    LONG count, finished;
    void *exception;
    uintptr_t private_storage[15];
    struct Group *original;
    uintptr_t remaining[7];
} Group;
typedef struct Record {
    HANDLE start, release;
    DWORD thread;
    LONG calls, cleanup, valid;
} Record;
typedef struct Chore Chore;
typedef Chore *(__cdecl *Delete)(Chore *, unsigned);
typedef void(__cdecl *Procedure)(Chore *);
struct Chore {
    Delete *vtable;
    Procedure run;
    Group *owner;
    Procedure wrapper;
    unsigned char lifetime, detached;
    Record *record;
};
_Static_assert(sizeof(Group) == 232 && offsetof(Group, original) == 168, "group ABI");
_Static_assert(offsetof(Chore, lifetime) == 32 && offsetof(Chore, record) == 40, "task_handle ABI");

typedef Group *(__cdecl *Ctor)(Group *);
typedef Group *(__cdecl *CtorToken)(Group *, void *);
typedef void(__cdecl *Op)(Group *);
typedef uint8_t(__cdecl *Query)(Group *);
typedef uint8_t(__cdecl *Current)(void);
typedef void(__cdecl *Schedule)(Group *, Chore *);
typedef void(__cdecl *ScheduleAt)(Group *, Chore *, void *);
typedef int(__cdecl *Wait)(Group *, Chore *);

static Op cancel;
static Current active;
static Query cancelling;
static Procedure check_handle;
static void __cdecl run(Chore *ch) {
    Record *r = ch->record;
    ++r->calls;
    r->thread = GetCurrentThreadId();
    if (r->start) {
        int ok = ch->owner && !active() && !cancelling(ch->owner);
        SetEvent(r->start);
        if (WaitForSingleObject(r->release, 5000) != WAIT_OBJECT_0 || !ok || !active() ||
            !cancelling(ch->owner))
            r->valid = 0;
    }
}

static Chore *__cdecl release(Chore *ch, unsigned flags) {
    Record *r = ch->record;
    ++r->cleanup;
    if (flags != 1 || ch->owner || !ch->wrapper)
        r->valid = 0;
    check_handle(ch);
    memset(ch, 0xdd, sizeof(*ch));
    if (!HeapFree(GetProcessHeap(), 0, ch))
        r->valid = 0;
    return NULL;
}
static Delete vtable[] = {release};

int main(void) {
    HMODULE h = LoadLibraryA("concrt140.dll");
    CHECK(h);
    Ctor ctor = (Ctor)GetProcAddress(h, "??0_TaskCollection@details@Concurrency@@QEAA@XZ");
    CtorToken ctor_token = (CtorToken)GetProcAddress(
        h, "??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z");
    Op destroy = (Op)GetProcAddress(h, "??1_TaskCollection@details@Concurrency@@QEAA@XZ");
    cancel = (Op)GetProcAddress(h, "?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ");
    cancelling = (Query)GetProcAddress(h, "?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ");
    Schedule schedule = (Schedule)GetProcAddress(
        h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
    ScheduleAt schedule_at = (ScheduleAt)GetProcAddress(
        h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z");
    Wait wait = (Wait)GetProcAddress(h, "?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_"
                                        "TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
    active = (Current)GetProcAddress(h, "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ");
    check_handle =
        (Procedure)GetProcAddress(h, "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ");
    CHECK(ctor && ctor_token && destroy && cancel && cancelling && schedule && schedule_at && wait &&
          active && check_handle);
    struct {
        uint64_t before;
        Group s;
        uint64_t after;
    } guarded;
    memset(&guarded, 0xa5, sizeof(guarded));
    Group *s = &guarded.s;
    CHECK(ctor(s) == s && s->original == s && s->flags == 0x0fffffff && s->context);
    DWORD caller = GetCurrentThreadId();
    for (int mode = 0; mode < 5; mode++) {
        Record r = {0};
        r.valid = 1;
        if (mode == 4) {
            r.start = CreateEventW(NULL, TRUE, FALSE, NULL);
            r.release = CreateEventW(NULL, TRUE, FALSE, NULL);
            CHECK(r.start && r.release);
        }
        Chore *ch = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*ch));
        CHECK(ch);
        ch->vtable = vtable;
        ch->run = run;
        ch->lifetime = 1;
        ch->record = &r;
        if (mode == 2 || mode == 3)
            cancel(s);
        int result;
        DWORD started = WAIT_OBJECT_0;
        if (mode == 0 || mode == 2)
            result = wait(s, ch);
        else {
            if (mode == 4)
                schedule(s, ch);
            else
                schedule_at(s, ch, NULL);
            if (mode == 4) {
                started = WaitForSingleObject(r.start, 5000);
                cancel(s);
                SetEvent(r.release);
            }
            result = wait(s, NULL);
        }
        if (r.start) {
            CHECK(CloseHandle(r.start));
            CHECK(CloseHandle(r.release));
        }
        CHECK(result == (mode >= 2 ? 2 : 1) && !cancelling(s));
        CHECK(!s->count && !active() && started == WAIT_OBJECT_0);
        CHECK(r.calls == ((mode == 2 || mode == 3) ? 0 : 1) && r.cleanup == 1 && r.valid);
        if (mode == 0)
            CHECK(r.thread == caller);
        if (mode == 4)
            CHECK(r.thread != caller);
    }
    Record borrowed = {0};
    Chore c = {0};
    c.run = run;
    c.record = &borrowed;
    schedule(s, &c);
    CHECK(wait(s, NULL) == 1 && !c.owner && c.wrapper && borrowed.calls == 1);
    CHECK(wait(s, &c) == 1 && borrowed.calls == 2 && !borrowed.cleanup);
    destroy(s);
    uint64_t token = 0x1234;
    CHECK(ctor_token(s, &token) == s && !s->token && cancelling(s));
    CHECK(wait(s, &c) == 2 && cancelling(s) && borrowed.calls == 2 && token == 0x1234);
    destroy(s);
    CHECK(guarded.before == UINT64_C(0xa5a5a5a5a5a5a5a5) && guarded.after == guarded.before);
    CHECK(FreeLibrary(h));
    puts("PASS legacy_task_group");
    return 0;
}
