// MSVC concrtrm.h, four-slot VC10 versus six-slot VC11+ manager interface.
#undef _WIN32_WINNT
#include "check.h"

typedef struct { void **vt; } Interface;
typedef struct Scheduler Scheduler;
typedef struct Context Context;
typedef Interface *(*Create)(void);
typedef Interface *(*Next)(Interface *);
typedef unsigned (*Get)(Interface *);
typedef void (*Method)(Interface *);
typedef void (*Remove)(Interface *, Scheduler *);
typedef Interface *(*Register)(Interface *, Scheduler *, unsigned);
typedef Interface *(*Initial)(Interface *, unsigned char);
typedef Interface *(*Oversubscribe)(Interface *, Interface *);
typedef void (*Bind)(Interface *, Context *);
typedef unsigned char (*Pause)(Interface *, Context *);
typedef void (*Topology)(Interface *, unsigned, unsigned *, unsigned **, unsigned *);
typedef void *(*Ctor)(void *);
typedef void (*Limits)(void *, unsigned, unsigned);
typedef unsigned (*Set)(void *, unsigned, unsigned);
static Ctor ctor;
static Limits limits;
static Set set;
#define GET(obj, i) ((Get)(obj)->vt[i])(obj)
#define NEXT(obj, i) ((Next)(obj)->vt[i])(obj)

struct Scheduler {
    void **vt;
    unsigned calls, count;
    Interface *roots[2];
};
static void *policy(Scheduler *this_, void *result) {
    ++this_->calls;
    ctor(result);
    limits(result, 1, 2);
    set(result, 3, 2);
    return result;
}
static void add(Scheduler *this_, Interface **values, unsigned count) {
    ++this_->calls;
    this_->count = count;
    if (count == 2) memcpy(this_->roots, values, sizeof(this_->roots));
}

struct Context {
    void **vt;
    Scheduler *scheduler;
    Interface *thread;
    Interface *root;
    HANDLE started, resume, done;
    DWORD tid;
    LONG progress;
};

static Scheduler *scheduler(Context *ctx) { return ctx->scheduler; }
static Interface *thread(Context *ctx) { return ctx->thread; }
static void bind(Context *ctx, Interface *value) { ctx->thread = value; }
static void dispatch(Context *ctx, unsigned *state) {
    ctx->tid = GetCurrentThreadId();
    if (state[0] != 8 || state[1] || !ctx->thread || !GET(ctx->thread, 0)) return;
    ((Method)ctx->thread->vt[3])(ctx->thread);
    InterlockedExchange(&ctx->progress, 1);
    SetEvent(ctx->started);
    if (WaitForSingleObject(ctx->resume, 10000) != WAIT_OBJECT_0) return;
    if (((Pause)ctx->root->vt[6])(ctx->root, ctx)) {
        InterlockedExchange(&ctx->progress, 2);
        if (((Pause)ctx->root->vt[6])(ctx->root, ctx)) {
            InterlockedExchange(&ctx->progress, 3);
        }
    }
    SetEvent(ctx->done);
}

static int execute(Interface *proxy, Scheduler *owner) {
    void *methods[] = {NULL, scheduler, thread, bind, dispatch};
    Context ctx = { .vt = methods, .scheduler = owner, .root = owner->roots[0] };
    ctx.started = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.resume = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.done = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ctx.started && ctx.resume && ctx.done);
    ((Bind)proxy->vt[2])(proxy, &ctx);
    CHECK(ctx.thread && GET(ctx.thread, 0));
    ((Bind)proxy->vt[3])(proxy, &ctx);
    ctx.thread = NULL;
    Interface *root = ctx.root;
    Bind activate = (Bind)root->vt[5];
    activate(root, &ctx);
    CHECK(WaitForSingleObject(ctx.started, 10000) == WAIT_OBJECT_0);
    CHECK(ctx.progress == 1 && ctx.tid != GetCurrentThreadId() && GET(root, 3) == 1);
    activate(root, &ctx);
    CHECK(SetEvent(ctx.resume));
    for (unsigned i = 0; i < 5000 && GET(root, 3); ++i) Sleep(1);
    CHECK(!GET(root, 3) && ctx.progress == 2);
    CHECK(WaitForSingleObject(ctx.done, 0) == WAIT_TIMEOUT);
    activate(root, &ctx);
    CHECK(WaitForSingleObject(ctx.done, 10000) == WAIT_OBJECT_0 && ctx.progress == 3);
    CHECK(CloseHandle(ctx.started) && CloseHandle(ctx.resume) && CloseHandle(ctx.done));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const char *versions[] = {"msvcr100.dll", "msvcr110.dll", "msvcr120.dll", "msvcr120_app.dll", "concrt140.dll"};
    const char *name = "?CreateResourceManager@Concurrency@@YAPEAUIResourceManager@1@XZ";
    HMODULE before = LoadLibraryA("msvcr90.dll");
    CHECK(before && !GetProcAddress(before, name));
    for (unsigned v = 0; v < 5; ++v) {
        HMODULE h = LoadLibraryA(versions[v]);
        CHECK(h);
        Create create = (void *)GetProcAddress(h, name);
        unsigned (*count)(void) = (void *)GetProcAddress(h, "?GetProcessorCount@Concurrency@@YAIXZ");
        ctor = (void *)GetProcAddress(h, "??0SchedulerPolicy@Concurrency@@QEAA@XZ");
        limits = (void *)GetProcAddress(h, "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z");
        set = (void *)GetProcAddress(h, "?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z");
        CHECK(create && count && ctor && limits && set);
        Interface *manager = create();
        CHECK(manager && create() == manager);
        CHECK(GET(manager, 0) == 3 && GET(manager, 1) == 2 && GET(manager, 1) == 1);
        unsigned n = 1, group = 0;
        ((Topology)manager->vt[v ? 5 : 3])(manager, 1, &n, NULL, &group);
        CHECK(n == 1 && !group);
        if (v) {
            CHECK(GET(manager, 3) == 1);
            Interface *node = NEXT(manager, 4);
            CHECK(node && !NEXT(node, 0) && !GET(node, 1) && !GET(node, 2));
            CHECK(count() && GET(node, 3) == count());
            unsigned seen = 0;
            uint64_t mask = 0;
            for (Interface *core = NEXT(node, 4); core; core = NEXT(core, 0)) {
                unsigned id = GET(core, 1);
                CHECK(id < 64 && !(mask & (1ULL << id)));
                mask |= 1ULL << id;
                ++seen;
            }
            CHECK(seen == count());
        }
        void *slots[] = {NULL, NULL, policy, add};
        Scheduler owner = { .vt = slots };
        Interface *proxy = ((Register)manager->vt[2])(manager, &owner, 0x10000);
        CHECK(proxy && owner.calls == 1 && GET(manager, 1) == 1);
        Interface *sub = ((Initial)proxy->vt[0])(proxy, 1);
        CHECK(sub && owner.calls == 2 && owner.count == 2 && GET(sub, 3) == 1);
        CHECK(!GET(sub, 0) && owner.roots[0] && owner.roots[1]);
        Interface *nested = NEXT(proxy, 4);
        CHECK(nested == sub && GET(sub, 3) == 1);
        ((Remove)nested->vt[2])(nested, &owner);
        CHECK(GET(sub, 3) == 1);
        CHECK(GET(owner.roots[0], 4) != GET(owner.roots[1], 4));
        CHECK(GET(owner.roots[0], 1) == GET(owner.roots[1], 1));
        Interface *extra = ((Oversubscribe)proxy->vt[5])(proxy, sub);
        CHECK(extra && GET(extra, 1) == GET(sub, 1) && GET(extra, 3) == 1);
        ((Remove)sub->vt[2])(sub, &owner);
        CHECK(!GET(extra, 3));
        ((Remove)extra->vt[2])(extra, &owner);
        if (v == 4) CHECK(!execute(proxy, &owner));
        ((Remove)owner.roots[1]->vt[2])(owner.roots[1], &owner);
        ((Method)proxy->vt[1])(proxy);
    }
    puts("PASS crt_resource_manager");
    return 0;
}
