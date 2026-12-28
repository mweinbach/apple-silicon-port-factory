// The x64 ABI is checked independently in context-abi.cpp. The VC11 .spec
// explicitly lists the hidden result pointer and VC12 omits it.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(*Current)(void);
typedef void *(*Wrap)(void *);
typedef void (*Default)(void *);
typedef void *(*Borrow)(void *, void *);
typedef unsigned char (*Blocked)(const void *);
typedef struct {
    Current current;
    Wrap wrap;
    Default empty;
    Borrow borrow;
    Blocked blocked;
    void *origin;
} Methods;

#define METHOD(field, type, name)                             \
    do {                                                      \
        m.field = (type)(uintptr_t)GetProcAddress(dll, name); \
        CHECK(m.field);                                       \
    } while (0)

static void *unwrap(const void *wrapper) {
    void *value;
    memcpy(&value, wrapper, sizeof(value));
    return value;
}

static DWORD WINAPI verify(void *raw) {
    Methods *m = raw;
    unsigned char bytes[sizeof(void *) + 2];
    memset(bytes, 0x6a, sizeof(bytes));
    void *result = bytes + 1;
    void *context = m->current();
    CHECK(context && context != m->origin);
    CHECK(m->wrap(result) == result);
    CHECK(unwrap(result) == context && !m->blocked(result));
    m->empty(result);
    CHECK(!unwrap(result));
    CHECK(m->borrow(result, context) == result && unwrap(result) == context);
    CHECK(m->current() == context && !m->blocked(result));
    CHECK(bytes[0] == 0x6a && bytes[sizeof(bytes) - 1] == 0x6a);
    return 0;
}

static int check_version(const char *name) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    Methods m = {0};
    METHOD(current, Current, "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ");
    METHOD(wrap, Wrap, "?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ");
    METHOD(empty, Default, "??_F_Context@details@Concurrency@@QEAAXXZ");
    METHOD(borrow, Borrow, "??0_Context@details@Concurrency@@QEAA@PEAVContext@2@@Z");
    METHOD(blocked, Blocked, "?_IsSynchronouslyBlocked@_Context@details@Concurrency@@QEBA_NXZ");
    CHECK(verify(&m) == 0);
    m.origin = m.current();
    HANDLE thread = CreateThread(NULL, 0, verify, &m, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD status = 1;
    CHECK(GetExitCodeThread(thread, &status) && !status);
    CHECK(CloseHandle(thread) && m.current() == m.origin);
    return 0;
}

typedef void (*PolicyArg)(const void *);
typedef void (*Limits)(void *, unsigned, unsigned);
typedef unsigned (*PolicyValue)(const void *, unsigned);
typedef void (*Dispose)(void *);
typedef void (*Reset)(void);
typedef unsigned (*Count)(void);

static int check_default_policy(void) {
    HMODULE dll = LoadLibraryA("concrt140.dll");
    CHECK(dll);
    struct {
        Wrap init;
        Dispose dispose;
        PolicyArg install;
        Reset reset;
        Limits limits;
        Current scheduler;
        Count count;
        Wrap policy;
        PolicyValue value;
    } m;
    METHOD(init, Wrap, "??0SchedulerPolicy@Concurrency@@QEAA@XZ");
    METHOD(dispose, Dispose, "??1SchedulerPolicy@Concurrency@@QEAA@XZ");
    METHOD(install, PolicyArg,
           "?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z");
    METHOD(reset, Reset, "?ResetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXXZ");
    METHOD(limits, Limits, "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z");
    METHOD(scheduler, Current, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    METHOD(count, Count, "?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ");
    METHOD(policy, Wrap, "?GetPolicy@CurrentScheduler@Concurrency@@SA?AVSchedulerPolicy@2@XZ");
    METHOD(value, PolicyValue, "?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z");
    unsigned char bytes[sizeof(void *) + 2];
    memset(bytes, 0x4f, sizeof(bytes));
    void *policy = bytes + 1;
    CHECK(m.init(policy) == policy);
    m.limits(policy, 1, 1);
    m.install(policy);
    m.reset();
    m.install(policy);
    m.limits(policy, 1, 2);
    m.dispose(policy);
    CHECK(m.scheduler() != NULL && m.count() == 1);
    m.reset();
    CHECK(m.policy(policy) == policy && m.value(policy, 1) == 1);
    m.dispose(policy);
    CHECK(bytes[0] == 0x4f && bytes[sizeof(bytes) - 1] == 0x4f);
    return 0;
}

int main(void) {
    CHECK(!check_default_policy());
    CHECK(!check_version("msvcr110.dll"));
    CHECK(!check_version("msvcr120.dll"));
    CHECK(!check_version("concrt140.dll"));
    puts("VC11, VC12 and ConcRT140 context hidden results and per-thread wrappers passed");
    puts("PASS concrt_context");
    return 0;
}
