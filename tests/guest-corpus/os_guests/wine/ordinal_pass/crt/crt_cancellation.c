// VC11 _CancellationTokenState, callback objects and inline reference release.
#undef _WIN32_WINNT
#include "check.h"

typedef void (*Method)(void *);
typedef void *(*Create)(void);
typedef void *(*Construct)(void *);
typedef void (*Link)(void *, void *);
typedef void *(*Register)(void *, Method, void *, int);
typedef void *(*Group)(void *, void *);
typedef unsigned char (*Query)(void *);
typedef struct {
    void *(*deleting)(void *, unsigned);
    Method destroy;
    Method execute;
} Vtable;
typedef struct {
    Vtable *vtable;
    LONG refs, pad;
    DWORD phase, reserved;
    void *event;
    void *token;
    void *previous;
    void *next;
} Registration;

static Method cancel;
static Link deregister;
static Registration *first, *second;
static unsigned calls, deleted;

static void drop(void *ptr) {
    Registration *ref = ptr;
    if (!InterlockedDecrement(&ref->refs)) ref->vtable->destroy(ref);
}
static void add(void *data) { calls += (unsigned)(uintptr_t)data; }
static void skip(void *token) {
    deregister(token, first);
    deregister(token, second);
    cancel(token);
    calls += 1;
}
static void run(void *ptr) {
    Registration *item = ptr;
    if (item->phase == GetCurrentThreadId()) calls += 8;
}
static void *deleting(void *ptr, unsigned flags) {
    deleted = flags;
    return ptr;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE old = LoadLibraryA("msvcr100.dll");
    HMODULE h = LoadLibraryA("msvcr110.dll");
    const char *make = "?_NewTokenState@_CancellationTokenState@details@Concurrency@@SAPEAV123@XZ";
    const char *release = "?_CleanupToken@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ";
    CHECK(old && h && !GetProcAddress(old, make) && !GetProcAddress(old, release));
    Create create = (void *)GetProcAddress(h, make);
    Construct ctor = (void *)GetProcAddress(h, "??0_CancellationTokenState@details@Concurrency@@AEAA@XZ");
    Method dtor = (void *)GetProcAddress(h, "??1_CancellationTokenState@details@Concurrency@@UEAA@XZ");
    Register reg = (void *)GetProcAddress(h, "?_RegisterCallback@_CancellationTokenState@details@Concurrency@@QEAAPEAV_CancellationTokenRegistration@23@P6AXPEAX@Z0H@Z");
    Link link = (void *)GetProcAddress(h, "?_RegisterCallback@_CancellationTokenState@details@Concurrency@@QEAAXPEAV_CancellationTokenRegistration@23@@Z");
    Method invoke = (void *)GetProcAddress(h, "?_Invoke@_CancellationTokenRegistration@details@Concurrency@@AEAAXXZ");
    Method destroy = (void *)GetProcAddress(h, "?_Destroy@_CancellationTokenState@details@Concurrency@@EEAAXXZ");
    cancel = (void *)GetProcAddress(h, "?_Cancel@_CancellationTokenState@details@Concurrency@@QEAAXXZ");
    deregister = (void *)GetProcAddress(h, "?_DeregisterCallback@_CancellationTokenState@details@Concurrency@@QEAAXPEAV_CancellationTokenRegistration@23@@Z");
    CHECK(create && ctor && dtor && reg && link && invoke && destroy && cancel && deregister);
    unsigned char storage[130];
    memset(storage, 0x79, sizeof(storage));
    CHECK(ctor(storage + 1) == storage + 1);
    dtor(storage + 1);
    CHECK(storage[0] == 0x79 && storage[129] == 0x79);

    Registration *token = create();
    CHECK(token && token->refs == 1 && !token->phase);
    first = reg(token, skip, token, 1);
    second = reg(token, add, (void *)100, 1);
    Registration *third = reg(token, add, (void *)2, 1);
    Registration *unused = reg(token, add, (void *)200, 1);
    CHECK(first && second && third && unused);
    CHECK(first->refs == 2 && first->token == token && !first->phase);
    deregister(token, unused);
    CHECK(unused->refs == 1 && unused->phase == 2);
    CHECK(first->previous == &third->previous && first->next == &second->previous);
    drop(unused);
    Vtable vtable = {deleting, destroy, run};
    Registration other = { .vtable = &vtable, .refs = 1, .phase = 3 };
    link(token, &other);
    CHECK(other.refs == 2 && !other.phase && other.token == token);
    deregister(token, &other);
    CHECK(other.refs == 1 && other.phase == 2);
    other.phase = 0;
    other.refs = 2;
    invoke(&other);
    CHECK(other.phase == 3 && other.refs == 1 && calls == 8);
    drop(&other);
    CHECK(deleted == 1);

    Group group = (void *)GetProcAddress(h, "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z");
    Query query = (void *)GetProcAddress(h, "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ");
    Method cleanup = (void *)GetProcAddress(h, release);
    CHECK(group && query && cleanup);
    uintptr_t g[7] = {0};
    CHECK(group(g, token) == g && (g[2] & 1) && !query(g) && token->refs == 2);
    cancel(token);
    cancel(token);
    CHECK(query(g) && token->phase == 2 && calls == 11);
    cleanup(g);
    CHECK(token->refs == 1 && first->phase == 3 && second->phase == 1 && third->phase == 3);
    CHECK(first->refs == 1 && second->refs == 1 && third->refs == 1);
    Registration *late = reg(token, add, (void *)4, 1);
    CHECK(late && late->phase == 3 && late->refs == 1 && calls == 15);
    drop(first);
    drop(second);
    drop(third);
    drop(late);

    const char *versions[] = {"msvcr120.dll", "msvcr120_app.dll", "concrt140.dll"};
    for (unsigned i = 0; i < 3; ++i) {
        HMODULE version = LoadLibraryA(versions[i]);
        CHECK(version);
        cleanup = (void *)GetProcAddress(version, release);
        CHECK(cleanup);
        g[2] = (uintptr_t)token;
        InterlockedIncrement(&token->refs);
        cleanup(g);
        CHECK(token->refs == 1 && g[2] == (uintptr_t)token);
        g[2] = 2;
        cleanup(g);
        CHECK(g[2] == 2);
    }
    drop(token);
    puts("PASS crt_cancellation");
    return 0;
}
