// Win64 constructor, virtual slot, field, callback and lock ABI checks for
// msvcr100/110/120. The tested object storage is intentionally byte-offset.
#undef _WIN32_WINNT
#include "check.h"

#define SYM(n) ((void *)GetProcAddress(crt, (n)))
typedef void *(__cdecl *DefaultCtor)(void *);
typedef void *(__cdecl *MessageCtor)(void *, const char *);
typedef void *(__cdecl *ErrorCtor)(void *, long);
typedef void *(__cdecl *MessageErrorCtor)(void *, const char *, long);
typedef long(__cdecl *GetError)(void *);
typedef const unsigned char *(__cdecl *TypeId)(void *);
typedef const char *(__cdecl *What)(void *);
typedef void *(__cdecl *Delete)(void *, unsigned);
typedef unsigned(__cdecl *Query)(void);
typedef void *(__cdecl *Binary)(void *, void *);
typedef void(__cdecl *Method)(void *);
typedef unsigned char(__cdecl *Try)(void *);

static void *pointer_at(const void *p) {
    void *v;
    memcpy(&v, p, sizeof(v));
    return v;
}
static uint32_t word_at(const void *p) {
    uint32_t n;
    memcpy(&n, p, sizeof(n));
    return n;
}
static int exceptions(HMODULE crt, unsigned version) {
    static const struct {
        const char *empty, *named, *type;
        unsigned min;
    } defs[] = {
#define PAIR(name, v)                                                              \
    {"??0" #name "@Concurrency@@QEAA@XZ", "??0" #name "@Concurrency@@QEAA@PEBD@Z", \
     ".?AV" #name "@Concurrency@@", v}
        PAIR(bad_target, 100),
        PAIR(context_self_unblock, 100),
        PAIR(context_unblock_unbalanced, 100),
        PAIR(default_scheduler_exists, 100),
        PAIR(improper_scheduler_reference, 100),
        PAIR(invalid_link_target, 100),
        PAIR(invalid_oversubscribe_operation, 100),
        PAIR(message_not_found, 100),
        PAIR(nested_scheduler_missing_detach, 100),
        PAIR(operation_timed_out, 100),
        PAIR(scheduler_not_attached, 100),
        PAIR(unsupported_os, 100),
        PAIR(invalid_operation, 100),
        PAIR(task_canceled, 110)
#undef PAIR
    };
    TypeId type_id = SYM("__RTtypeid");
    CHECK(type_id);
    for (unsigned i = 0; i < sizeof(defs) / sizeof(defs[0]); ++i) {
        DefaultCtor empty = SYM(defs[i].empty);
        MessageCtor named = SYM(defs[i].named);
        if (defs[i].min > version) {
            CHECK(!empty && !named);
            continue;
        }
        CHECK(empty && named);
        unsigned char buf[26];
        memset(buf, 0xee, sizeof(buf));
        unsigned char *obj = buf + 1;
        CHECK(empty(obj) == obj);
        void **vt = pointer_at(obj);
        CHECK(vt && vt[0] && vt[1] && !pointer_at(obj + 8) && !word_at(obj + 16));
        const unsigned char *type = type_id(obj);
        CHECK(type && !strcmp((const char *)type + 16, defs[i].type));
        CHECK(!strcmp(((What)vt[1])(obj), "Unknown exception"));
        CHECK(((Delete)vt[0])(obj, 0) == obj);
        char msg[] = "lost worker";
        CHECK(named(obj, msg) == obj);
        CHECK(vt == pointer_at(obj) && word_at(obj + 16) == 1 && pointer_at(obj + 8) != msg);
        msg[0] = 'X';
        CHECK(type_id(obj) == type);
        CHECK(!strcmp(((What)vt[1])(obj), "lost worker"));
        CHECK(((Delete)vt[0])(obj, 0) == obj);
        CHECK(!word_at(obj + 16) && !pointer_at(obj + 8));
        CHECK(buf[0] == 0xee && buf[25] == 0xee);
    }
    if (version >= 110) {
        ErrorCtor by_code = SYM("??0scheduler_worker_creation_error@Concurrency@@QEAA@J@Z");
        MessageErrorCtor named = SYM("??0scheduler_worker_creation_error@Concurrency@@QEAA@PEBDJ@Z");
        GetError get = SYM("?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ");
        CHECK(by_code && named && get);
        unsigned char buf[34];
        memset(buf, 0xee, sizeof(buf));
        unsigned char *obj = buf + 1;
        CHECK(by_code(obj, E_FAIL) == obj && get(obj) == E_FAIL);
        void **vt = pointer_at(obj);
        const unsigned char *type = type_id(obj);
        CHECK(type && !strcmp((const char *)type + 16, ".?AVscheduler_worker_creation_error@Concurrency@@"));
        CHECK(((Delete)vt[0])(obj, 0) == obj);
        CHECK(named(obj, "bad worker", E_INVALIDARG) == obj);
        CHECK(get(obj) == E_INVALIDARG && word_at(obj + 24) == (uint32_t)E_INVALIDARG);
        CHECK(type_id(obj) == type && !strcmp(((What)vt[1])(obj), "bad worker"));
        CHECK(((Delete)vt[0])(obj, 0) == obj);
        CHECK(buf[0] == 0xee && buf[33] == 0xee);
    }
    return 0;
}

static int locks(HMODULE crt) {
    DefaultCtor rw_init = SYM("??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ");
    Method read = SYM("?_AcquireRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    Method done_read = SYM("?_ReleaseRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    Method write = SYM("?_AcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    Method done_write = SYM("?_ReleaseWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ");
    Try try_write = SYM("?_TryAcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAA_NXZ");
    CHECK(rw_init && read && done_read && write && done_write && try_write);
    unsigned char buf[10];
    memset(buf, 0xbc, sizeof(buf));
    unsigned char *obj = buf + 1;
    CHECK(rw_init(obj) == obj && !word_at(obj) && !word_at(obj + 4));
    read(obj);
    CHECK(!try_write(obj));
    done_read(obj);
    CHECK(try_write(obj) && word_at(obj) == UINT32_MAX);
    done_write(obj);
    write(obj);
    CHECK(!try_write(obj));
    done_write(obj);
    CHECK(!word_at(obj) && !word_at(obj + 4));
    DefaultCtor init = SYM("??0_ReentrantLock@details@Concurrency@@QEAA@XZ");
    Method acquire = SYM("?_Acquire@_ReentrantLock@details@Concurrency@@QEAAXXZ");
    Method release = SYM("?_Release@_ReentrantLock@details@Concurrency@@QEAAXXZ");
    Try take = SYM("?_TryAcquire@_ReentrantLock@details@Concurrency@@QEAA_NXZ");
    CHECK(init && acquire && release && take && init(obj) == obj);
    acquire(obj);
    CHECK(take(obj) && word_at(obj) == 2 && word_at(obj + 4) == GetCurrentThreadId());
    release(obj);
    CHECK(word_at(obj) == 1);
    release(obj);
    CHECK(!word_at(obj));
    Binary construct = SYM("??0_SpinLock@details@Concurrency@@QEAA@AECJ@Z");
    Method destroy = SYM("??1_SpinLock@details@Concurrency@@QEAA@XZ");
    unsigned char flag[] = {0xee, 0, 0, 0, 0, 0xee};
    CHECK(construct && destroy && construct(obj, flag + 1) == obj);
    CHECK(pointer_at(obj) == flag + 1 && word_at(flag + 1) == 1);
    destroy(obj);
    CHECK(!word_at(flag + 1) && flag[0] == 0xee && flag[5] == 0xee);
    CHECK(buf[0] == 0xbc && buf[9] == 0xbc);
    return 0;
}

static int contexts(HMODULE crt, unsigned version) {
    Query cpus = SYM("?GetProcessorCount@Concurrency@@YAIXZ");
    Query nodes = SYM("?GetProcessorNodeCount@Concurrency@@YAIXZ");
    Query next_context = SYM("?GetExecutionContextId@Concurrency@@YAIXZ");
    Query next_scheduler = SYM("?GetSchedulerId@Concurrency@@YAIXZ");
    CHECK(cpus && nodes && next_context && next_scheduler);
    CHECK(cpus() >= nodes() && nodes() == 1);
    unsigned a = next_context(), b = next_scheduler();
    CHECK(a != UINT32_MAX && a != next_context());
    CHECK(b != UINT32_MAX && b != next_scheduler());
    if (version >= 110) {
        Query os = SYM("?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ");
        void(__cdecl * yield)(void) = SYM("?_UnderlyingYield@details@Concurrency@@YAXXZ");
        size_t *(__cdecl * depth)(void) =
            SYM("?_GetCurrentInlineDepth@_StackGuard@details@Concurrency@@CAAEA_KXZ");
        Method init = SYM("??_F_Context@details@Concurrency@@QEAAXXZ");
        Binary wrap = SYM("??0_Context@details@Concurrency@@QEAA@PEAVContext@2@@Z");
        CHECK(os && yield && depth && init && wrap);
        CHECK(os() == 6);
        unsigned char buf[10];
        memset(buf, 0x93, sizeof(buf));
        init(buf + 1);
        CHECK(!pointer_at(buf + 1));
        CHECK(wrap(buf + 1, crt) == buf + 1 && pointer_at(buf + 1) == crt);
        CHECK(buf[0] == 0x93 && buf[9] == 0x93);
        size_t *counter = depth();
        CHECK(counter);
        size_t initial = *counter;
        ++*counter;
        yield();
        CHECK(depth() == counter && *counter == initial + 1);
        --*counter;
    }
    const char *ctors[] = {"??0?$_SpinWait@$00@details@Concurrency@@QEAA@P6AXXZ@Z",
                           "??0?$_SpinWait@$0A@@details@Concurrency@@QEAA@P6AXXZ@Z"};
    const char *copies[] = {"??4?$_SpinWait@$00@details@Concurrency@@QEAAAEAV012@AEBV012@@Z",
                            "??4?$_SpinWait@$0A@@details@Concurrency@@QEAAAEAV012@AEBV012@@Z"};
    for (int j = 0; j < 2; ++j) {
        Binary create = SYM(ctors[j]), copy = SYM(copies[j]);
        unsigned char buf[50];
        memset(buf, 0x89, sizeof(buf));
        unsigned char *u = buf + 1, *v = buf + 25;
        CHECK(create && copy && create(u, (void *)next_context) == u);
        CHECK(copy(v, u) == v && copy(v, v) == v);
        CHECK(!memcmp(u, v, 12) && pointer_at(v + 16) == (void *)next_context);
        CHECK(buf[0] == 0x89 && buf[49] == 0x89);
    }
    return 0;
}
int main(void) {
    const WCHAR *names[] = {L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    for (unsigned i = 0; i < 3; ++i) {
        HMODULE crt = LoadLibraryW(names[i]);
        CHECK(crt);
        CHECK(!exceptions(crt, 100 + 10 * i));
        CHECK(!locks(crt));
        CHECK(!contexts(crt, 100 + 10 * i));
        CHECK(FreeLibrary(crt));
    }
    puts("PASS legacy_concrt");
    return 0;
}
