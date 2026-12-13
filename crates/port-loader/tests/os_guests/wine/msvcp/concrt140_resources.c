#undef _WIN32_WINNT
#include "check.h"

#define LOAD(type, local, symbol)                              \
    type local = (type)(uintptr_t)GetProcAddress(dll, symbol); \
    CHECK(local != NULL)

typedef void (*SetMask)(uintptr_t);
typedef void (*SetGroups)(uint16_t, const GROUP_AFFINITY *);
typedef unsigned (*Query)(void);
typedef void *(*Get)(void);
typedef void (*SendTask)(void (*)(void *), void *);
typedef void *(*CurrentLocation)(void *);
typedef uint8_t (*Available)(const void *);
typedef struct {
    HANDLE finished;
    GROUP_AFFINITY actual;
    CurrentLocation current;
    Available available;
    Query vproc;
    Get context;
    unsigned cpu, location_cpu, kind, root, from_vtable;
    int available_here;
} Check;
static void posted(void *raw) {
    Check *c = raw;
    unsigned char place[24] = {0};
    if (GetThreadGroupAffinity(GetCurrentThread(), &c->actual)) {
        c->cpu = GetCurrentProcessorNumber();
        c->root = c->vproc();
        typedef unsigned (*Id)(void *);
        typedef struct {
            Id unused, get_vproc;
        } Methods;
        const Methods **ctx = c->context();
        c->from_vtable = (*ctx)->get_vproc(ctx);
        c->current(place);
        memcpy(&c->kind, place, 4);
        memcpy(&c->location_cpu, place + 8, 4);
        c->available_here = c->available(place);
    }
    SetEvent(c->finished);
}

#pragma pack(push, 1)
typedef struct Timer Timer;
typedef struct {
    void *dtor;
    void (*fire)(Timer *);
} TimerMethods;
struct Timer {
    const TimerMethods *methods;
    void *timer;
    uint32_t ms;
    uint8_t repeating, padding[3];
    HANDLE fired;
    uint32_t count;
};
#pragma pack(pop)
typedef Timer *(*TimerCtor)(Timer *, uint32_t, uint8_t);
typedef void (*TimerStep)(Timer *);
static void timer_fired(Timer *t) {
    ++t->count;
    SetEvent(t->fired);
}
static const TimerMethods timer_methods = {NULL, timer_fired};
static int check_timer(HMODULE dll) {
    LOAD(TimerCtor, init, "??0_Timer@details@Concurrency@@IEAA@I_N@Z");
    LOAD(TimerStep, start, "?_Start@_Timer@details@Concurrency@@IEAAXXZ");
    LOAD(TimerStep, stop, "?_Stop@_Timer@details@Concurrency@@IEAAXXZ");
    LOAD(TimerStep, drop, "??1_Timer@details@Concurrency@@MEAA@XZ");
    unsigned char bytes[sizeof(Timer) + 2] = {0};
    Timer *timer = (Timer *)(bytes + 1);
    CHECK(init(timer, 10, 0) == timer && timer->ms == 10);
    timer->methods = &timer_methods;
    timer->fired = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(timer->fired);
    for (uint32_t i = 1; i <= 2; ++i) {
        start(timer);
        CHECK(timer->timer != NULL);
        CHECK(WaitForSingleObject(timer->fired, 5000) == WAIT_OBJECT_0);
        stop(timer);
        CHECK(!timer->timer && timer->count == i);
    }
    stop(timer);
    CHECK(CloseHandle(timer->fired));
    drop(timer);
    CHECK(!bytes[0] && !bytes[sizeof(bytes) - 1]);
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryA("concrt140.dll");
    CHECK(dll);
    LOAD(SetMask, select_mask, "?set_task_execution_resources@Concurrency@@YAX_K@Z");
    LOAD(SetGroups, select_groups, "?set_task_execution_resources@Concurrency@@YAXGPEAU_GROUP_AFFINITY@@@Z");
    LOAD(Query, processors, "?GetProcessorCount@Concurrency@@YAIXZ");
    LOAD(Query, concurrency, "?_GetConcurrency@details@Concurrency@@YAIXZ");
    LOAD(Query, vprocs, "?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ");
    LOAD(Query, virtual_id, "?VirtualProcessorId@Context@Concurrency@@SAIXZ");
    LOAD(Get, context, "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ");
    LOAD(Get, current_scheduler, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    LOAD(CurrentLocation, location, "?current@location@Concurrency@@SA?AV12@XZ");
    LOAD(Available, available, "?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z");
    LOAD(SendTask, queue, "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0@Z");
    DWORD_PTR process = 0, system = 0;
    CHECK(GetProcessAffinityMask(GetCurrentProcess(), &process, &system) && process != 0);
    uintptr_t low = process & (~process + 1);
    uintptr_t high = 1;
    while (high <= (process >> 1))
        high <<= 1;
    CHECK((process & high) != 0);
    select_mask(low);
    CHECK(processors() == 1 && concurrency() == 1);
    GROUP_AFFINITY group = {0};
    group.Mask = high;
    unsigned char odd[sizeof(group) + 2] = {0};
    memcpy(odd + 1, &group, sizeof(group));
    select_groups(1, (const GROUP_AFFINITY *)(odd + 1));
    CHECK(!memcmp(odd + 1, &group, sizeof(group)) && !odd[0] && !odd[sizeof(odd) - 1]);
    CHECK(current_scheduler() != NULL && vprocs() == 1);
    CHECK(virtual_id() == UINT32_MAX);
    Check c = {0};
    c.vproc = virtual_id;
    c.context = context;
    c.current = location;
    c.available = available;
    c.finished = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(c.finished);
    queue(posted, &c);
    CHECK(WaitForSingleObject(c.finished, 5000) == WAIT_OBJECT_0);
    CHECK(c.actual.Group == 0 && c.actual.Mask == high);
    CHECK(c.cpu < 64 && ((uintptr_t)1 << c.cpu) == high);
    CHECK(c.kind == 3 && c.location_cpu == c.cpu && c.available_here == 1);
    CHECK(c.root != UINT32_MAX && c.root == c.from_vtable);
    unsigned root = c.root;
    c.root = UINT32_MAX;
    queue(posted, &c);
    CHECK(WaitForSingleObject(c.finished, 5000) == WAIT_OBJECT_0);
    CHECK(c.root == root && c.from_vtable == root && virtual_id() == UINT32_MAX);
    CHECK(CloseHandle(c.finished));
    DWORD_PTR after = 0;
    CHECK(GetProcessAffinityMask(GetCurrentProcess(), &after, &system) && after == process);
    CHECK(!check_timer(dll));
    puts("concrt140 guest affinity, queued worker location and timer callbacks passed");
    puts("PASS concrt140_resources");
    return 0;
}
