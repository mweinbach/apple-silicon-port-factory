// A Win64 guest for the v4 ConcRT container ABI. See Wine 12.0-rc2
// dlls/concrt140/details.c (Copyright 2010 Piotr Caban for CodeWeavers)
// and dlls/msvcp120/tests/msvcp120.c. SPDX-License-Identifier: LGPL-2.1-or-later
#undef _WIN32_WINNT
#include "check.h"
#include <stdlib.h>

#define LOAD(type, local, symbol)                              \
    type local = (type)(uintptr_t)GetProcAddress(dll, symbol); \
    CHECK(local != NULL)

#pragma pack(push, 1)
typedef struct Queue Queue;
typedef struct {
    void (*move)(Queue *, unsigned char *, size_t, void *);
    void (*copy)(Queue *, unsigned char *, size_t, const void *);
    void (*take)(Queue *, void *, unsigned char *, size_t);
    void *dtor;
    unsigned char *(*allocate)(Queue *);
    void (*release)(Queue *, unsigned char *);
} QueueMethods;
struct Queue {
    const QueueMethods *methods;
    void *data;
    size_t count;
    size_t width;
};
typedef struct Vector Vector;
struct Vector {
    unsigned char *(*allocate)(Vector *, size_t);
    unsigned char *slots[3];
    size_t first_block, len;
    unsigned char **table;
};
#pragma pack(pop)
_Static_assert(sizeof(Queue) == 32 && sizeof(Vector) == 56, "Win64 layouts required");

typedef Queue *(*QueueCtor)(Queue *, size_t);
typedef void (*QueueVoid)(Queue *);
typedef void (*QueueCopy)(Queue *, const void *);
typedef void (*QueueMove)(Queue *, void *);
typedef unsigned char (*QueuePop)(Queue *, void *);
typedef unsigned char (*QueueEmpty)(const Queue *);
typedef size_t (*QueueSize)(const Queue *);
typedef void (*QueueSwap)(Queue *, Queue *);

static size_t allocations, releases, copies, moves, taken, reentered;
static QueueSize query_size;
static unsigned char *q_alloc(Queue *q) {
    unsigned char *p = malloc(1 + 16 + q->count * q->width);
    if (!p)
        return NULL;
    ++allocations;
    return p + 1;
}
static void q_free(Queue *q, unsigned char *page) {
    (void)q;
    ++releases;
    free(page - 1);
}
static void q_copy(Queue *q, unsigned char *page, size_t i, const void *from) {
    ++copies;
    if (query_size(q) != 0)
        ++reentered;
    memcpy(page + 16 + i * q->width, from, q->width);
}
static void q_move(Queue *q, unsigned char *page, size_t i, void *from) {
    ++moves;
    memcpy(page + 16 + i * q->width, from, q->width);
    memset(from, 0, q->width);
}
static void q_take(Queue *q, void *out, unsigned char *page, size_t i) {
    ++taken;
    memcpy(out, page + 16 + i * q->width, q->width);
    memset(page + 16 + i * q->width, 0x56, q->width);
}
static const QueueMethods queue_methods = {q_move, q_copy, q_take, NULL, q_alloc, q_free};

static int exercise_queue(HMODULE dll, int vc10) {
    allocations = releases = copies = moves = taken = reentered = 0;
    LOAD(QueueCtor, ctor, "??0_Concurrent_queue_base_v4@details@Concurrency@@IEAA@_K@Z");
    LOAD(QueueVoid, dtor, "??1_Concurrent_queue_base_v4@details@Concurrency@@MEAA@XZ");
    LOAD(QueueEmpty, empty, "?_Internal_empty@_Concurrent_queue_base_v4@details@Concurrency@@IEBA_NXZ");
    LOAD(QueueSize, count, "?_Internal_size@_Concurrent_queue_base_v4@details@Concurrency@@IEBA_KXZ");
    LOAD(QueueCopy, push, "?_Internal_push@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXPEBX@Z");
    QueueMove move = NULL;
    LOAD(QueuePop, pop,
         "?_Internal_pop_if_present@_Concurrent_queue_base_v4@details@Concurrency@@IEAA_NPEAX@Z");
    LOAD(QueueVoid, finish, "?_Internal_finish_clear@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXXZ");
    QueueSwap swap = NULL;
    if (!vc10) {
        move = (QueueMove)(uintptr_t)GetProcAddress(
            dll, "?_Internal_move_push@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXPEAX@Z");
        swap = (QueueSwap)(uintptr_t)GetProcAddress(
            dll, "?_Internal_swap@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXAEAV123@@Z");
        CHECK(move && swap);
    }
    query_size = count;
    unsigned char storage[sizeof(Queue) + 2];
    memset(storage, 0xad, sizeof(storage));
    Queue *q = (Queue *)(storage + 1);
    Queue dest;
    CHECK(ctor(q, 8) == q && ctor(&dest, 8) == &dest);
    CHECK(q->data != NULL && q->count == 32 && q->width == 8);
    CHECK(empty(q) && count(q) == 0);
    CHECK(((uintptr_t)q->data & 63) == 0);
    // VC10 has five virtual methods, beginning at copy instead of move.
    q->methods = dest.methods = vc10 ? (const QueueMethods *)&queue_methods.copy : &queue_methods;
    for (uint64_t i = 1; i <= 257; ++i) {
        uint64_t value = i;
        if (!vc10 && (i & 1)) {
            move(q, &value);
            CHECK(value == 0);
        } else {
            push(q, &value);
            CHECK(value == i);
        }
        CHECK(count(q) == i);
    }
    if (vc10) {
        CHECK(moves == 0 && copies == 257 && reentered == 257 && allocations == 9);
    } else {
        CHECK(moves == 129 && copies == 128 && reentered == 128 && allocations == 9);
    }
// The MSVC iterator consists of an opaque cursor and an inline item pointer.
#pragma pack(push, 1)
    typedef struct {
        void *cursor;
        const unsigned char *item;
    } Iter;
#pragma pack(pop)
    typedef Iter *(*Begin)(Iter *, const Queue *);
    typedef void (*Step)(Iter *);
    typedef void (*Clone)(Iter *, const Iter *);
    LOAD(Begin, begin,
         "??0_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAA@AEBV_Concurrent_queue_base_v4@12@@"
         "Z");
    LOAD(Step, dispose, "??1_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAA@XZ");
    LOAD(Step, advance, "?_Advance@_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAAXXZ");
    LOAD(Clone, clone, "?_Assign@_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAAXAEBV123@@Z");
    unsigned char iter_bytes[18];
    memset(iter_bytes, 0x43, sizeof(iter_bytes));
    Iter *it = (Iter *)(iter_bytes + 1);
    Iter copy = {0};
    CHECK(begin(it, q) == it && it->item);
    clone(&copy, it);
    CHECK(copy.item == it->item && copy.cursor != it->cursor);
    for (uint64_t i = 1; i <= 257; ++i) {
        CHECK(it->item != NULL);
        uint64_t value = 0;
        memcpy(&value, it->item, sizeof(value));
        CHECK(value == i);
        advance(it);
    }
    CHECK(!it->item && copy.item);
    uint64_t saved = 0;
    memcpy(&saved, copy.item, sizeof(saved));
    CHECK(saved == 1);
    dispose(it);
    dispose(&copy);
    CHECK(iter_bytes[0] == 0x43 && iter_bytes[17] == 0x43);
    Queue *source = q;
    if (!vc10) {
        swap(q, &dest);
        CHECK(empty(q) && count(&dest) == 257);
        source = &dest;
    }
    uint64_t out = 0;
    for (uint64_t i = 1; i <= 257; ++i) {
        CHECK(pop(source, &out) == 1 && out == i);
    }
    CHECK(pop(source, &out) == 0 && out == 257 && taken == 257 && releases == 8);
    finish(q);
    finish(&dest);
    CHECK(releases == allocations);
    dtor(q);
    dtor(&dest);
    CHECK(storage[0] == 0xad && storage[sizeof(storage) - 1] == 0xad);
    return 0;
}

typedef void (*Destroy)(void *, size_t);
typedef void (*Fill)(void *, const void *, size_t);
typedef void (*VectorDtor)(Vector *);
typedef size_t (*VectorCapacity)(const Vector *);
typedef void (*VectorReserve)(Vector *, size_t, size_t, size_t);
typedef size_t (*VectorGrow)(Vector *, size_t, size_t, Fill, const void *);
typedef void (*VectorResize)(Vector *, size_t, size_t, size_t, Destroy, Fill, const void *);
typedef size_t (*VectorClear)(Vector *, Destroy);
typedef size_t (*SegmentIndex)(size_t);
typedef void *(*VectorPush)(Vector *, size_t, size_t *);
static size_t constructed, destroyed, vector_allocations, vector_releases;
static unsigned char *vector_allocate(Vector *v, size_t count) {
    (void)v;
    unsigned char *p = calloc(1, 1 + 4 * count);
    if (!p)
        return NULL;
    ++vector_allocations;
    return p + 1;
}
static void fill(void *dst, const void *elem, size_t count) {
    for (size_t i = 0; i < count; ++i)
        memcpy((unsigned char *)dst + 4 * i, elem, 4);
    constructed += count;
}
static void destroy(void *p, size_t count) {
    memset(p, 0xcc, 4 * count);
    destroyed += count;
}
static uint32_t load_u32(const unsigned char *p) {
    uint32_t result;
    memcpy(&result, p, 4);
    return result;
}

static int exercise_vector(HMODULE dll) {
    constructed = destroyed = vector_allocations = vector_releases = 0;
    LOAD(SegmentIndex, index, "?_Segment_index_of@_Concurrent_vector_base_v4@details@Concurrency@@KA_K_K@Z");
    LOAD(VectorDtor, dtor, "??1_Concurrent_vector_base_v4@details@Concurrency@@IEAA@XZ");
    LOAD(VectorCapacity, capacity,
         "?_Internal_capacity@_Concurrent_vector_base_v4@details@Concurrency@@IEBA_KXZ");
    LOAD(VectorReserve, reserve,
         "?_Internal_reserve@_Concurrent_vector_base_v4@details@Concurrency@@IEAAX_K00@Z");
    LOAD(VectorPush, push,
         "?_Internal_push_back@_Concurrent_vector_base_v4@details@Concurrency@@IEAAPEAX_KAEA_K@Z");
    LOAD(VectorGrow, grow,
         "?_Internal_grow_by@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_K_K0P6AXPEAXPEBX0@Z2@Z");
    LOAD(VectorResize, resize,
         "?_Internal_resize@_Concurrent_vector_base_v4@details@Concurrency@@IEAAX_K00P6AXPEAX0@ZP6AX1PEBX0@"
         "Z3@Z");
    LOAD(VectorClear, clear,
         "?_Internal_clear@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_KP6AXPEAX_K@Z@Z");
    CHECK(index(0) == 0 && index(8) == 3 && index(SIZE_MAX) == 63);
    unsigned char storage[sizeof(Vector) + 2] = {0};
    Vector *v = (Vector *)(storage + 1);
    v->allocate = vector_allocate;
    v->table = v->slots;
    CHECK(capacity(v) == 0);
    uint32_t value = 47;
    size_t position = SIZE_MAX;
    unsigned char *ptr = push(v, 4, &position);
    CHECK(ptr != NULL && position == 0 && capacity(v) == 2);
    fill(ptr, &value, 1);
    CHECK(grow(v, 4, 4, fill, &value) == 1);
    CHECK(v->len == 5 && v->first_block == 1 && capacity(v) == 8);
    CHECK(load_u32(v->slots[2]) == 47);
    reserve(v, 9, 4, 16);
    CHECK(capacity(v) == 16 && v->len == 5 && v->table != v->slots);
    CHECK(((uintptr_t)v->table & 63) == 0);
    value = 19;
    resize(v, 9, 4, 16, destroy, fill, &value);
    CHECK(v->len == 9 && load_u32(v->table[3]) == 19 && constructed == 9);
    resize(v, 5, 4, 16, destroy, fill, &value);
    CHECK(v->len == 5 && destroyed == 4);
    CHECK(load_u32(v->table[2]) == 47 && load_u32(v->table[2] + 4) == 0xccccccccu);
    size_t blocks = clear(v, destroy);
    CHECK(v->len == 0 && blocks == 4 && constructed == destroyed);
    for (size_t i = 0; i < blocks; ++i) {
        if (!i || i >= v->first_block) {
            free(v->table[i] - 1);
            ++vector_releases;
        }
    }
    CHECK(vector_allocations == vector_releases);
    dtor(v);
    return 0;
}

static int exercise_rwlock(HMODULE dll) {
    typedef void *(*Ctor)(void *);
    typedef void (*Action)(void *);
    typedef unsigned char (*Try)(void *);
    LOAD(Ctor, ctor, "??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ");
    LOAD(Action, read, "?_AcquireRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    LOAD(Action, write, "?_AcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    LOAD(Action, release_read, "?_ReleaseRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    LOAD(Action, release_write, "?_ReleaseWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    LOAD(Try, try_write, "?_TryAcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAA_NXZ");
    unsigned char bytes[10];
    memset(bytes, 0xab, sizeof(bytes));
    void *lock = bytes + 1;
    CHECK(ctor(lock) == lock);
    read(lock);
    CHECK(!try_write(lock));
    release_read(lock);
    CHECK(try_write(lock));
    release_write(lock);
    write(lock);
    release_write(lock);
    CHECK(bytes[0] == 0xab && bytes[9] == 0xab);
    return 0;
}

static int exercise_cache(HMODULE dll) {
    typedef size_t (*Line)(void);
    typedef void *(*Allocate)(size_t, size_t, void *);
    typedef void (*Free)(void *);
    LOAD(Line, line, "?NFS_GetLineSize@details@Concurrency@@YA_KXZ");
    LOAD(Allocate, allocate, "?NFS_Allocate@details@Concurrency@@YAPEAX_K0PEAX@Z");
    LOAD(Free, release, "?NFS_Free@details@Concurrency@@YAXPEAX@Z");
    CHECK(line() == 64);
    void *small = allocate(0, 8, NULL);
    CHECK(small && !((uintptr_t)small & 63));
    unsigned char *block = allocate(17, 13, small);
    CHECK(block && block != small && !((uintptr_t)block & 63));
    memset(block, 0x4b, 17 * 13);
    CHECK(block[17 * 13 - 1] == 0x4b);
    release(small);
    release(block);
    release(NULL);
    return 0;
}

static int exercise_spin_locks(HMODULE dll) {
    typedef void *(*Borrow)(void *, void *);
    typedef void *(*Construct)(void *);
    typedef unsigned char (*Try)(void *);
    typedef void (*Act)(void *);
    LOAD(Borrow, spin, "??0_SpinLock@details@Concurrency@@QEAA@AECJ@Z");
    LOAD(Act, drop_spin, "??1_SpinLock@details@Concurrency@@QEAA@XZ");
    LOAD(Construct, reentrant, "??0_ReentrantLock@details@Concurrency@@QEAA@XZ");
    LOAD(Act, take, "?_Acquire@_ReentrantLock@details@Concurrency@@QEAAXXZ");
    LOAD(Try, attempt, "?_TryAcquire@_ReentrantLock@details@Concurrency@@QEAA_NXZ");
    LOAD(Act, release, "?_Release@_ReentrantLock@details@Concurrency@@QEAAXXZ");
    unsigned char lock_bytes[10] = {0};
    void *lock = lock_bytes + 1;
    unsigned char flag[6] = {0};
    CHECK(spin(lock, flag + 1) == lock && flag[1] == 1);
    drop_spin(lock);
    CHECK(flag[1] == 0);
    CHECK(reentrant(lock) == lock);
    take(lock);
    CHECK(attempt(lock));
    release(lock);
    release(lock);
    CHECK(attempt(lock));
    release(lock);
    CHECK(lock_bytes[0] == 0 && lock_bytes[9] == 0);
    return 0;
}

typedef unsigned int (*GetId)(void);
typedef size_t *(*Depth)(void);
typedef void (*TaskProc)(void *);
typedef struct {
    HANDLE fired;
    GetId current_group;
    Depth depth;
    unsigned int seen;
    size_t own_depth;
} Scheduled;
static void scheduled_task(void *p) {
    Scheduled *state = p;
    state->seen = state->current_group();
    state->own_depth = *state->depth();
    SetEvent(state->fired);
}

static int exercise_resources(HMODULE dll) {
    typedef void *(*Get)(void);
    typedef unsigned int (*Log)(size_t);
    typedef void *(*Location)(void *);
    typedef void *(*Numa)(void *, unsigned short);
    typedef unsigned char (*Available)(const void *);
    typedef struct Group Group;
    typedef struct {
        void (*schedule)(Group *, TaskProc, void *);
        unsigned int (*id)(Group *);
        unsigned int (*retain)(Group *);
        unsigned int (*release)(Group *);
    } Methods;
    struct Group {
        const Methods *methods;
    };
    typedef Group *(*MakeGroup)(void *);
    LOAD(GetId, context_id, "?GetExecutionContextId@Concurrency@@YAIXZ");
    LOAD(GetId, scheduler_id, "?GetSchedulerId@Concurrency@@YAIXZ");
    LOAD(GetId, current_id, "?Id@CurrentScheduler@Concurrency@@SAIXZ");
    LOAD(GetId, os, "?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ");
    LOAD(GetId, current_group, "?ScheduleGroupId@Context@Concurrency@@SAIXZ");
    LOAD(Get, scheduler, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    LOAD(Log, top_bit, "?Log2@details@Concurrency@@YAK_K@Z");
    LOAD(Location, current, "?current@location@Concurrency@@SA?AV12@XZ");
    LOAD(Location, node, "?_Current_node@location@Concurrency@@SA?AV12@XZ");
    LOAD(Numa, numa, "?from_numa_node@location@Concurrency@@SA?AV12@G@Z");
    LOAD(Available, available, "?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z");
    LOAD(Depth, depth, "?_GetCurrentInlineDepth@_StackGuard@details@Concurrency@@CAAEA_KXZ");
    LOAD(MakeGroup, make_group,
         "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@AEAVlocation@2@@Z");
    CHECK(scheduler_id() != scheduler_id() && context_id() != context_id());
    CHECK(os() == 6 && top_bit(SIZE_MAX) == 63 && top_bit(1ULL << 37) == 37 && top_bit(7) == 2);
    unsigned char scratch[26];
    memset(scratch, 0x63, sizeof(scratch));
    void *placement = scratch + 1;
    CHECK(node(placement) == placement);
    if (current_id() == UINT32_MAX)
        CHECK(!available(placement) && current_id() == UINT32_MAX);
    CHECK(scheduler() != NULL && current_id() != UINT32_MAX);
    CHECK(available(placement) && load_u32(placement) == 2);
    CHECK(numa(placement, 65535) == placement && !available(placement));
    CHECK(load_u32(scratch + 9) == 65535);
    CHECK(numa(placement, 0) == placement && available(placement));
    CHECK(current(placement) == placement && available(placement));
    CHECK(load_u32(placement) == 3 && scratch[0] == 0x63 && scratch[25] == 0x63);
    size_t *ours = depth();
    CHECK(ours && !*ours);
    ++*ours;
    Group *group = make_group(placement);
    CHECK(group && group->methods);
    unsigned int group_id = group->methods->id(group);
    CHECK(group->methods->retain(group) == 2 && group->methods->release(group) == 1);
    Scheduled state = {CreateEventW(NULL, TRUE, FALSE, NULL), current_group, depth, UINT32_MAX, SIZE_MAX};
    CHECK(state.fired && group_id != UINT32_MAX);
    group->methods->schedule(group, scheduled_task, &state);
    group->methods->release(group);
    CHECK(WaitForSingleObject(state.fired, 5000) == WAIT_OBJECT_0);
    CHECK(state.seen == group_id && state.own_depth == 0 && *depth() == 1);
    --*ours;
    CHECK(CloseHandle(state.fired));
    return 0;
}

static VOID CALLBACK fire_timer(void *context, BOOLEAN fired) {
    if (fired)
        SetEvent(context);
}

static int exercise_shared_timer(HMODULE dll) {
    typedef HANDLE (*QueueFn)(void);
    LOAD(QueueFn, queue, "?GetSharedTimerQueue@details@Concurrency@@YAPEAXXZ");
    HANDLE q = queue(), done = CreateEventW(NULL, TRUE, FALSE, NULL), timer = NULL;
    CHECK(q && done && queue() == q);
    CHECK(CreateTimerQueueTimer(&timer, q, fire_timer, done, 20, 0, 0));
    CHECK(WaitForSingleObject(done, 5000) == WAIT_OBJECT_0);
    CHECK(DeleteTimerQueueTimer(q, timer, INVALID_HANDLE_VALUE));
    CHECK(CloseHandle(done));
    return 0;
}

// Wine 12.0-rc2 dlls/concrt140/tests/concrt140.c, Copyright 2020
// Daniel Lehman, LGPL-2.1-or-later. Check the guest virtual callback,
// including repeat=false, zero period, a real periodic timer and stop.
#pragma pack(push, 1)
typedef struct Periodic Periodic;
typedef struct {
    void (*reserved)(void);
    void (*callback)(Periodic *);
} PeriodicMethods;
struct Periodic {
    const PeriodicMethods *methods;
    void *timer;
    unsigned int elapse;
    unsigned char repeat, padding[3];
    HANDLE event;
};
#pragma pack(pop)

static void periodic_callback(Periodic *self) {
    SetEvent(self->event);
}

static int exercise_derived_timer(HMODULE dll) {
    typedef Periodic *(*Ctor)(Periodic *, unsigned int, unsigned char);
    typedef void (*Act)(Periodic *);
    LOAD(Ctor, ctor, "??0_Timer@details@Concurrency@@IEAA@I_N@Z");
    LOAD(Act, dtor, "??1_Timer@details@Concurrency@@MEAA@XZ");
    LOAD(Act, start, "?_Start@_Timer@details@Concurrency@@IEAAXXZ");
    LOAD(Act, stop, "?_Stop@_Timer@details@Concurrency@@IEAAXXZ");
    const PeriodicMethods methods = {NULL, periodic_callback};
    unsigned char allocation[sizeof(Periodic) + 2];
    memset(allocation, 0x63, sizeof(allocation));
    Periodic *self = (Periodic *)(allocation + 1);
    self->event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(self->event);
    for (unsigned mode = 0; mode < 3; ++mode) {
        const unsigned interval = (mode == 2 ? 0 : 12);
        CHECK(ctor(self, interval, mode != 0) == self);
        CHECK(self->methods && !self->timer && self->elapse == interval);
        CHECK(self->repeat == (mode != 0));
        self->methods = &methods;
        start(self);
        CHECK(self->timer && WaitForSingleObject(self->event, 5000) == WAIT_OBJECT_0);
        if (mode == 1) {
            CHECK(WaitForSingleObject(self->event, 5000) == WAIT_OBJECT_0);
            stop(self);
            CHECK(!self->timer && ResetEvent(self->event));
        }
        CHECK(WaitForSingleObject(self->event, 45) == WAIT_TIMEOUT);
        dtor(self);
        CHECK(!self->timer);
    }
    CHECK(CloseHandle(self->event));
    CHECK(allocation[0] == 0x63 && allocation[sizeof(allocation) - 1] == 0x63);
    return 0;
}

typedef unsigned char (*AgentTransition)(void *);
typedef int (*AgentStatus)(void *);
typedef struct {
    void (*reserved)(void);
    void (*run)(void *);
} AgentMethods;
#pragma pack(push, 1)
typedef struct {
    const AgentMethods *methods;
    unsigned char guest_private[2048];
    AgentTransition done, cancel;
    AgentStatus status;
    GetId group;
    unsigned int actual_group;
    int observed;
    unsigned char cancel_result;
} SampleAgent;
#pragma pack(pop)

static void sample_run(void *p) {
    SampleAgent *a = p;
    a->observed = a->status(a);
    a->cancel_result = a->cancel(a);
    a->actual_group = a->group();
    a->done(a);
}
static const AgentMethods sample_methods = {NULL, sample_run};

static int exercise_agents(HMODULE dll) {
    typedef void *(*Get)(void);
    typedef void *(*Construct)(void *);
    typedef void *(*ConstructOn)(void *, void *);
    typedef void (*Destruct)(void *);
    typedef int (*Terminal)(void *, uint32_t);
    typedef void (*All)(size_t, void **, int *, uint32_t);
    typedef void (*Any)(size_t, void **, int *, size_t *, uint32_t);
    LOAD(Construct, init, "??0agent@Concurrency@@QEAA@XZ");
    LOAD(ConstructOn, on_group, "??0agent@Concurrency@@QEAA@AEAVScheduleGroup@1@@Z");
    LOAD(ConstructOn, on_scheduler, "??0agent@Concurrency@@QEAA@AEAVScheduler@1@@Z");
    LOAD(Destruct, dispose, "??1agent@Concurrency@@UEAA@XZ");
    LOAD(AgentTransition, start, "?start@agent@Concurrency@@QEAA_NXZ");
    LOAD(AgentTransition, cancel, "?cancel@agent@Concurrency@@QEAA_NXZ");
    LOAD(AgentTransition, done, "?done@agent@Concurrency@@IEAA_NXZ");
    LOAD(AgentStatus, status, "?status@agent@Concurrency@@QEAA?AW4agent_status@2@XZ");
    LOAD(Terminal, wait, "?wait@agent@Concurrency@@SA?AW4agent_status@2@PEAV12@I@Z");
    LOAD(All, wait_all, "?wait_for_all@agent@Concurrency@@SAX_KPEAPEAV12@PEAW4agent_status@2@I@Z");
    LOAD(Any, wait_one, "?wait_for_one@agent@Concurrency@@SAX_KPEAPEAV12@AEAW4agent_status@2@AEA_KI@Z");
    LOAD(Get, get_scheduler, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    LOAD(Get, make_group, "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@XZ");
    LOAD(GetId, current_group, "?ScheduleGroupId@Context@Concurrency@@SAIXZ");
    typedef struct {
        void *schedule;
        unsigned int (*id)(void *);
        unsigned int (*retain)(void *);
        unsigned int (*release)(void *);
    } GroupTable;
    const GroupTable **g = make_group();
    CHECK(g && *g);
    unsigned int expected_group = (*g)->id(g);
    unsigned char storage[sizeof(SampleAgent) + 2];
    memset(storage, 0x6c, sizeof(storage));
    SampleAgent *a = (SampleAgent *)(storage + 1);
    for (unsigned mode = 0; mode < 3; ++mode) {
        void *result;
        if (!mode)
            result = init(a);
        else if (mode == 1)
            result = on_scheduler(a, get_scheduler());
        else
            result = on_group(a, g);
        CHECK(result == a && status(a) == 0);
        a->methods = &sample_methods;
        a->cancel = cancel;
        a->done = done;
        a->status = status;
        a->group = current_group;
        a->observed = -1;
        a->cancel_result = 0xff;
        CHECK(start(a));
        CHECK(wait(a, 5000) == 3);
        CHECK(a->observed == 2 && !a->cancel_result);
        if (mode == 2)
            CHECK(a->actual_group == expected_group);
        CHECK(!start(a) && !cancel(a) && status(a) == 3);
        dispose(a);
    }
    (*g)->release(g);
    SampleAgent b;
    CHECK(init(a) == a && init(&b) == &b);
    CHECK(cancel(&b) && !cancel(&b) && !start(&b));
    void *agents[2] = {a, &b};
    int states[2] = {-1, -1};
    size_t index = SIZE_MAX;
    wait_one(2, agents, states, &index, 0);
    CHECK(index == 1 && states[0] == 4);
    CHECK(cancel(a));
    wait_all(2, agents, states, 0);
    CHECK(states[0] == 4 && states[1] == 4);
    dispose(a);
    dispose(&b);
    CHECK(storage[0] == 0x6c && storage[sizeof(storage) - 1] == 0x6c);
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryA("concrt140.dll");
    CHECK(dll != NULL);
    CHECK(!exercise_queue(dll, 0));
    CHECK(!exercise_vector(dll));
    CHECK(!exercise_rwlock(dll));
    CHECK(!exercise_spin_locks(dll));
    CHECK(!exercise_cache(dll));
    const char *versions[] = {"msvcp100.dll", "msvcp110.dll", "msvcp120.dll"};
    for (unsigned i = 0; i < 3; ++i) {
        HMODULE legacy = LoadLibraryA(versions[i]);
        CHECK(legacy && !exercise_cache(legacy));
        CHECK(!exercise_queue(legacy, i == 0));
        CHECK(!exercise_vector(legacy));
    }
    CHECK(!exercise_resources(dll));
    CHECK(!exercise_shared_timer(dll));
    CHECK(!exercise_derived_timer(dll));
    CHECK(!exercise_agents(dll));
    puts("concrt140 containers, locks, resources, scheduler, shared timer and agents passed");
    puts("PASS concrt140_containers");
    return 0;
}
