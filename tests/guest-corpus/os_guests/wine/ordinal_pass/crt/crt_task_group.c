// x64 VC10 has no cancellation-token slot. A caller-owned task keeps the
// same owner and procedure fields through VC11/12's larger collection.
#undef _WIN32_WINNT
#include "check.h"

typedef struct Chore Chore;
struct Chore {
    void **vtable;
    void (*procedure)(Chore *);
    void *owner;
    void *wrapper;
    unsigned char owned;
    void *expected;
    LONG hits;
};

static void run(Chore *task) {
    InterlockedExchangeAdd(&task->hits, task->owner == task->expected ? 1 : 100);
}

typedef void *(*Ctor)(void *);
typedef void (*Method)(void *);
typedef unsigned char (*Query)(void *);
typedef void (*Submit)(void *, Chore *);
typedef int (*Join)(void *, Chore *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const char *versions[] = {"msvcr100.dll", "msvcr110.dll", "msvcr120.dll", "msvcr120_app.dll"};
    for (unsigned v = 0; v < 4; ++v) {
        HMODULE h = LoadLibraryA(versions[v]);
        CHECK(h);
        Ctor ctor = (void *)GetProcAddress(h, "??0_TaskCollection@details@Concurrency@@QEAA@XZ");
        Method destroy = (void *)GetProcAddress(h, "??1_TaskCollection@details@Concurrency@@QEAA@XZ");
        Query query = (void *)GetProcAddress(h, "?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ");
        Method cancel = (void *)GetProcAddress(h, "?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ");
        Submit submit = (void *)GetProcAddress(h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
        Join join = (void *)GetProcAddress(h, "?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
        CHECK(ctor && destroy && query && cancel && submit && join);
        CHECK(!!GetProcAddress(h, "??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z") == !!v);
        CHECK(!!GetProcAddress(h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z") == !!v);
        unsigned char storage[234];
        memset(storage, 0x5d, sizeof(storage));
        unsigned char *group = storage + 1;
        unsigned size = v ? 232 : 192;
        CHECK(ctor(group) == group && !query(group));
        void *original;
        memcpy(&original, group + (v ? 168 : 144), sizeof(original));
        CHECK(original == group);
        Chore chore = {0};
        chore.procedure = run;
        chore.expected = group;
        cancel(group);
        CHECK(query(group) && join(group, &chore) == 2);
        CHECK(!chore.hits && !query(group));
        submit(group, &chore);
        CHECK(join(group, NULL) == 1 && chore.hits == 1 && !chore.owner);
        CHECK(join(group, &chore) == 1 && chore.hits == 2 && !chore.owner);
        destroy(group);
        CHECK(storage[0] == 0x5d);
        for (unsigned i = size; i < sizeof(storage) - 1; ++i) CHECK(group[i] == 0x5d);
    }
    puts("PASS crt_task_group");
    return 0;
}
