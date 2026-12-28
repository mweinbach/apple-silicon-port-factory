#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>

// VC11 layout from Wine 12.0-rc2 dlls/msvcrt/concurrency.c,
// Copyright 2017 Piotr Caban. SPDX-License-Identifier: LGPL-2.1-or-later
// VC10 x64 _Schedule increments +24 and _RunAndWait uses +28 for
// completions. The context at +16 precedes those fields without a token.
typedef struct {
    void *context;
    LONG count, finished;
    uintptr_t exception;
    void *event;
} Progress;
typedef struct {
    void *parent;
    unsigned flags;
    Progress progress;
} Collection100;
typedef struct {
    void *parent;
    unsigned flags;
    void *token;
    Progress progress;
} Collection110;
typedef union {
    struct { Collection100 value; uint64_t guard; } v100;
    Collection110 v110;
} Collection;
#define GUARD UINT64_C(0xadc44918e11f0b73)
typedef struct Chore Chore;
typedef void(__cdecl *Proc)(Chore *);
struct Chore {
    void *vft;
    Proc proc;
    Collection *owner;
    Proc wrapper;
    void *extra[6];
    int runs;
    DWORD thread;
};
_Static_assert(sizeof(Collection100) == 48 && offsetof(Collection100, progress.finished) == 28, "VC10 collection");
_Static_assert(sizeof(Collection110) == 56 && offsetof(Collection110, progress.finished) == 36, "VC11 collection");
_Static_assert(offsetof(Collection, v100.guard) == 48, "VC10 guard");
_Static_assert(offsetof(Chore, owner) == 16 && offsetof(Chore, runs) == 80, "Win64 chore");

typedef Collection *(__cdecl *Ctor)(Collection *, void *);
typedef void(__cdecl *Op)(Collection *);
typedef uint8_t(__cdecl *Signal)(Collection *);
typedef void(__cdecl *Schedule)(Collection *, Chore *);
typedef void(__cdecl *ScheduleAt)(Collection *, Chore *, void *);
typedef int(__cdecl *Join)(Collection *, Chore *);
typedef LONG **(__cdecl *Beacon)(LONG **);
typedef void(__cdecl *Drop)(LONG **);
typedef uint8_t(__cdecl *Confirm)(LONG **);

static void __cdecl run(Chore *chore) {
    chore->runs += 1;
    chore->thread = GetCurrentThreadId();
}

static int exercise(const char *dll, int vc110) {
    HMODULE mod = LoadLibraryA(dll);
    CHECK(mod);
    Schedule schedule = (Schedule)GetProcAddress(
        mod, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
    Join wait = (Join)GetProcAddress(mod, "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?"
                                          "AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
    Signal cancelled =
        (Signal)GetProcAddress(mod, "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ");
    Op cancel = (Op)GetProcAddress(mod, "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ");
    Op abort_all = (Op)GetProcAddress(mod, "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ");
    Proc check =
        (Proc)GetProcAddress(mod, "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ");
    CHECK(schedule && wait && cancelled && cancel && abort_all && check);

    // VC100 uses an inline ctor and both runtimes have an inline dtor.
    Collection empty = {0};
    if (vc110) {
        empty.v110.flags = 0x1fffffff;
        empty.v110.progress.finished = INT32_MIN;
    } else {
        empty.v100.value.flags = 0x1fffffff;
        empty.v100.value.progress.finished = INT32_MIN;
        empty.v100.guard = GUARD;
    }
    Collection s = empty;
    Progress *progress = vc110 ? &s.v110.progress : &s.v100.value.progress;
    Chore a = {0}, b = {0}, main_job = {0};
    a.proc = b.proc = main_job.proc = run;
    Ctor ctor = NULL;
    if (vc110) {
        ctor = (Ctor)GetProcAddress(
            mod, "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z");
        ScheduleAt at =
            (ScheduleAt)GetProcAddress(mod, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@"
                                            "QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z");
        Beacon make = (Beacon)GetProcAddress(mod, "??0_Cancellation_beacon@details@Concurrency@@QEAA@XZ");
        Drop drop = (Drop)GetProcAddress(mod, "??1_Cancellation_beacon@details@Concurrency@@QEAA@XZ");
        Confirm confirm = (Confirm)GetProcAddress(
            mod, "?_Confirm_cancel@_Cancellation_beacon@details@Concurrency@@QEAA_NXZ");
        CHECK(ctor && at && make && drop && confirm);
        LONG *value = NULL;
        CHECK(make(&value) == &value && value && !*value);
        CHECK(!confirm(&value) && *value == -1);
        drop(&value);
        memset(&s, 0xcc, sizeof(s));
        CHECK(ctor(&s, NULL) == &s && !progress->count && progress->finished == INT32_MIN);
        at(&s, &b, NULL);
    }
    schedule(&s, &a);
    DWORD tid = GetCurrentThreadId();
    CHECK(wait(&s, &main_job) == 1);
    CHECK(main_job.runs == 1 && main_job.thread == tid);
    CHECK(a.runs == 1 && b.runs == vc110 && !a.owner && !b.owner && a.wrapper);
    CHECK(!progress->count && !progress->finished && !cancelled(&s) && progress->context);
    CHECK(vc110 || s.v100.guard == GUARD);
    check(&a);

    s = empty;
    if (ctor)
        CHECK(ctor(&s, NULL) == &s);
    cancel(&s);
    CHECK(cancelled(&s) && wait(&s, NULL) == 2);
    CHECK((progress->exception & 2) && (vc110 || s.v100.guard == GUARD));

    s = empty;
    if (ctor)
        CHECK(ctor(&s, NULL) == &s);
    abort_all(&s);
    CHECK(!progress->count && !progress->finished && cancelled(&s));
    CHECK(vc110 || s.v100.guard == GUARD);
    CHECK(FreeLibrary(mod));
    return 0;
}

int main(void) {
    CHECK(!exercise("msvcr100.dll", 0));
    CHECK(!exercise("msvcr110.dll", 1));
    puts("PASS legacy_tasks_old");
    return 0;
}
