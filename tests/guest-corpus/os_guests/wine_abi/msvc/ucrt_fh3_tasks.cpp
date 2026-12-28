// Compile twice with build_fh3_tasks.sh to supply a real type_info vtable
// in a separate translation unit. Clang emits all MSVC EH and RTTI records.
// No C++ headers, Windows SDK or standard libraries are needed.
using DWORD = unsigned long;
using Address = unsigned long long;
struct Record {
    DWORD code, flags;
    Record *nested;
    void *pc;
    DWORD count;
    Address info[15];
};
extern "C" {
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
__declspec(dllimport) void *GetProcessHeap();
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) int HeapValidate(void *, DWORD, const void *);
__declspec(dllimport) Record **__current_exception();
__declspec(dllimport) void **__current_exception_context();
__declspec(dllimport) unsigned char __uncaught_exception();
__declspec(dllimport) int _IsExceptionObjectToBeDestroyed(const void *);
__declspec(dllimport) void __std_exception_destroy(void *);
__declspec(dllimport) void __std_exception_copy(const void *, void *);
}
class type_info {
  public:
    virtual ~type_info() noexcept;
    static void operator delete(void *) noexcept {
        ExitProcess(248);
    }
};
#ifdef TYPE_INFO_ANCHOR
type_info::~type_info() noexcept = default;
extern "C" const void *volatile anchor;
const void *volatile anchor;
extern "C" void anchor_info() {
    type_info t;
    anchor = &t;
}
#else
template <unsigned N> void say(const char (&s)[N]) {
    DWORD n = 0;
    if (!WriteFile(GetStdHandle((DWORD)-11), s, N - 1, &n, nullptr) || n != N - 1)
        ExitProcess(251);
}
__declspec(noreturn) __declspec(noinline) void fail(int line) {
    char text[] = "UCRT_FH3_TASKS: FAIL line 000\n";
    text[26] = '0' + (line / 100) % 10;
    text[27] = '0' + (line / 10) % 10;
    text[28] = '0' + line % 10;
    say(text);
    ExitProcess(line);
}
#define VERIFY(x)           \
    do {                    \
        if (!(x))           \
            fail(__LINE__); \
    } while (0)
static bool eq(const char *a, const char *b) {
    if (!a || !b)
        return false;
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}
static bool owned(const void *p) {
    return HeapValidate(GetProcessHeap(), 0, p) != 0;
}
static volatile unsigned destructors, guards;
static const void *volatile original, *volatile original_msg, *volatile copied_msg;

namespace std {
class exception {
    struct Message {
        const char *what;
        bool owned;
    } message;

  public:
    exception() noexcept : message{"guest instance", false} {}
    exception(const exception &source) noexcept {
        __std_exception_copy(&source.message, &message);
    }
    virtual ~exception() noexcept {
        if (message.owned) {
            VERIFY(owned(message.what) && message.what == copied_msg);
            ++destructors;
        }
        __std_exception_destroy(&message);
    }
    virtual const char *what() const noexcept {
        return message.what;
    }
    static void operator delete(void *) noexcept {
        fail(__LINE__);
    }
};
} // namespace std
static_assert(sizeof(std::exception) == 24);

struct Guard {
    ~Guard() noexcept {
        VERIFY(__uncaught_exception());
        ++guards;
    }
};
static void check_catch(const std::exception &e, const char *raw, const char *what, bool value) {
    VERIFY(!__uncaught_exception() && *__current_exception_context());
    Record *r = *__current_exception();
    VERIFY(r && r->code == 0xe06d7363 && r->count == 4 && r->info[2]);
    auto root = (const std::exception *)r->info[1];
    VERIFY(owned(root) && !_IsExceptionObjectToBeDestroyed(root));
    const bool dynamic = !eq(what, "Unknown exception");
    VERIFY(owned(root->what()) == dynamic && eq(root->what(), what));
    VERIFY(eq((const char *)&typeid(e) + 16, raw));
    VERIFY(owned(e.what()) == dynamic && eq(e.what(), what));
    if (original)
        VERIFY(original == root && original_msg == root->what());
    original = root;
    original_msg = root->what();
    if (value) {
        VERIFY(root != &e && root->what() != e.what());
        copied_msg = e.what();
    } else
        VERIFY(root == &e);
}
static void check_idle(unsigned unwind_count, unsigned destroyed) {
    VERIFY(!__uncaught_exception() && !*__current_exception() && !*__current_exception_context());
    VERIFY(guards == unwind_count && destructors == destroyed);
    VERIFY(original && original_msg && _IsExceptionObjectToBeDestroyed(original));
    VERIFY(!owned(original) && !owned(original_msg));
    if (destroyed)
        VERIFY(copied_msg && !owned(copied_msg));
    original = original_msg = copied_msg = nullptr;
    guards = destructors = 0;
}
// Layout and diagnostics checked against Wine 12.0-rc2
// dlls/msvcrt/concurrency.c, Piotr Caban 2017, LGPL-2.1-or-later.
#ifndef POLICY_ONLY
namespace Concurrency {
class invalid_multiple_scheduling : public std::exception {};
class missing_wait : public std::exception {};
} // namespace Concurrency
using Duplicate = Concurrency::invalid_multiple_scheduling;
using Missing = Concurrency::missing_wait;
struct Collection {
    void *parent;
    unsigned flags;
    void *token, *context;
    int count, finished;
    void *exception, *event;
};
struct Chore {
    void **vft;
    void (*procedure)(Chore *);
    Collection *owner;
    void (*wrapper)(Chore *);
    void *reserved[6];
};
static_assert(sizeof(Collection) == 56 && sizeof(Chore) == 80);
using Ctor = Collection *(*)(Collection *, void *);
using Dtor = void (*)(Collection *);
using Schedule = void (*)(Collection *, Chore *);
using ScheduleAt = void (*)(Collection *, Chore *, void *);
using RunAndWait = int (*)(Collection *, Chore *);
static Ctor ctor;
static Dtor dtor;
static Schedule schedule;
static ScheduleAt schedule_at;
static RunAndWait run_and_wait;
static volatile unsigned invoked;
static void run(Chore *) {
    ++invoked;
}
static void bind(const char *dll, int version) {
    void *h = LoadLibraryA(dll);
    VERIFY(h);
    ctor = (Ctor)GetProcAddress(
        h, "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z");
    dtor = (Dtor)GetProcAddress(h, "??1_StructuredTaskCollection@details@Concurrency@@QEAA@XZ");
    schedule = (Schedule)GetProcAddress(
        h, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
    schedule_at = (ScheduleAt)GetProcAddress(h, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@"
                                                "QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z");
    run_and_wait =
        (RunAndWait)GetProcAddress(h, "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_"
                                      "TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
    VERIFY(schedule && run_and_wait);
    if (version >= 110)
        VERIFY(ctor && schedule_at);
    if (version >= 120)
        VERIFY(dtor);
}
static constexpr auto duplicate_name = ".?AVinvalid_multiple_scheduling@Concurrency@@";
static constexpr auto duplicate_what = "Chore scheduled multiple times";
static constexpr auto missing_name = ".?AVmissing_wait@Concurrency@@";
static constexpr auto missing_what = "Missing call to _RunAndWait";
static __declspec(noinline) void duplicate(int version, Collection *external = nullptr) {
    Collection local{};
    Collection &s = external ? *external : local;
    Chore c{};
    c.procedure = run;
    if (version >= 110)
        VERIFY(ctor(&s, nullptr) == &s);
    else {
        s.flags = 0x1fffffff;
        s.finished = (int)0x80000000;
    }
    c.owner = &s;
    invoked = 0;
    try {
        Guard first;
        schedule(&s, &c);
        fail(__LINE__);
    } catch (const Missing &) {
        fail(__LINE__);
    } catch (const Duplicate &e) {
        check_catch(e, duplicate_name, duplicate_what, false);
    }
    check_idle(1, 0);
    VERIFY(!invoked && !s.count && c.owner == &s);
    if (version >= 110) {
        try {
            Guard first;
            schedule_at(&s, &c, nullptr);
            fail(__LINE__);
        } catch (Duplicate e) {
            check_catch(e, duplicate_name, duplicate_what, true);
        }
        check_idle(1, 1);
        VERIFY(!invoked && !s.count && c.owner == &s);
    }
    try {
        Guard first;
        (void)run_and_wait(&s, &c);
        fail(__LINE__);
    } catch (std::exception e) {
        check_catch(e, ".?AVexception@std@@", duplicate_what, true);
    }
    check_idle(1, 1);
    VERIFY(!invoked && !s.count && c.owner == &s);
    c.owner = nullptr;
    if (version >= 120)
        dtor(&s);
}
static __declspec(noinline) void start(Collection &s, Chore &c, bool unstructured) {
    c.procedure = run;
    invoked = 0;
    VERIFY(ctor(&s, nullptr) == &s);
    schedule(&s, &c);
    if (!unstructured)
        VERIFY(s.count == 1);
}
static __declspec(noinline) void missing_ref(Collection *external = nullptr) {
    Collection local{};
    Collection &s = external ? *external : local;
    Chore c{};
    start(s, c, external != nullptr);
    try {
        Guard first;
        dtor(&s);
        fail(__LINE__);
    } catch (const Duplicate &) {
        fail(__LINE__);
    } catch (const Missing &e) {
        check_catch(e, missing_name, missing_what, false);
    }
    check_idle(1, 0);
    if (external)
        VERIFY(c.owner == nullptr);
}
static __declspec(noinline) void missing_value(Collection *external = nullptr) {
    Collection local{};
    Collection &s = external ? *external : local;
    Chore c{};
    start(s, c, external != nullptr);
    try {
        Guard first;
        dtor(&s);
        fail(__LINE__);
    } catch (Missing e) {
        check_catch(e, missing_name, missing_what, true);
    }
    check_idle(1, 1);
    if (external)
        VERIFY(c.owner == nullptr);
}
struct OnUnwind {
    Collection *s;
    ~OnUnwind() noexcept {
        VERIFY(__uncaught_exception());
        dtor(s);
        ++guards;
    }
};
static __declspec(noinline) void suppress_on_unwind(Collection *external = nullptr) {
    Collection local{};
    Collection &s = external ? *external : local;
    Chore c{};
    start(s, c, external != nullptr);
    try {
        OnUnwind g{&s};
        throw 27;
    } catch (int n) {
        VERIFY(n == 27 && guards == 1);
    }
    VERIFY(!__uncaught_exception() && !*__current_exception());
    guards = 0;
    if (external)
        VERIFY(c.owner == nullptr);
}
static void test(const char *dll) {
    bind(dll, 120);
    duplicate(120);
    say("UCRT_FH3_TASKS: duplicate schedule, location and run-and-wait\n");
    missing_ref();
    missing_value();
    say("UCRT_FH3_TASKS: missing wait by reference and by value\n");
    suppress_on_unwind();
    say("UCRT_FH3_TASKS: no secondary throw on unwind\n");
}
#ifdef UNSTRUCTURED_TASKS
using DefaultCtor = Collection *(*)(Collection *);
using Cancel = void (*)(Collection *);
using IsCanceling = bool (*)(Collection *);
static DefaultCtor plain_ctor;
static Cancel cancel;
static IsCanceling canceling;
struct Group {
    Address before;
    Collection group;
    Address tail[22];
    Address after;
    Group() : before(0x5656565656565656), after(0xabababababababab) {}
    void intact() const {
        VERIFY(before == 0x5656565656565656 && after == 0xabababababababab);
    }
};
static_assert(sizeof(Group) == 232 + 16 && __builtin_offsetof(Group, tail) == 64);
static void bind_group() {
    void *h = LoadLibraryA("concrt140.dll");
    VERIFY(h);
    plain_ctor = (DefaultCtor)GetProcAddress(h, "??0_TaskCollection@details@Concurrency@@QEAA@XZ");
    ctor = (Ctor)GetProcAddress(
        h, "??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z");
    dtor = (Dtor)GetProcAddress(h, "??1_TaskCollection@details@Concurrency@@QEAA@XZ");
    cancel = (Cancel)GetProcAddress(h, "?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ");
    canceling = (IsCanceling)GetProcAddress(h, "?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ");
    schedule = (Schedule)GetProcAddress(
        h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z");
    schedule_at = (ScheduleAt)GetProcAddress(
        h, "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z");
    run_and_wait = (RunAndWait)GetProcAddress(h, "?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_"
                                                 "TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z");
    VERIFY(plain_ctor && ctor && dtor && cancel && canceling && schedule && schedule_at && run_and_wait);
}
static __declspec(noinline) void cycle_group(bool plain) {
    Group storage;
    auto *s = &storage.group;
    VERIFY((plain ? plain_ctor(s) : ctor(s, nullptr)) == s);
    storage.intact();
    VERIFY(!s->parent && s->flags == 0x0fffffff && !s->token && s->context);
    VERIFY(!s->count && s->finished == (int)0x80000000 && !s->exception);
    VERIFY(storage.tail[(168 - 56) / 8] == (Address)s);
    VERIFY(!canceling(s));
    Chore c{};
    c.procedure = run;
    invoked = 0;
    schedule(s, &c);
    VERIFY(run_and_wait(s, nullptr) == 1);
    VERIFY(invoked == 1 && !c.owner && c.wrapper);
    VERIFY(s->flags == 0x0fffffff && !s->count && s->finished == (int)0x80000000);
    schedule_at(s, &c, nullptr);
    VERIFY(run_and_wait(s, nullptr) == 1);
    VERIFY(invoked == 2 && !c.owner && c.wrapper);
    cancel(s);
    VERIFY(canceling(s));
    VERIFY(run_and_wait(s, nullptr) == 2);
    VERIFY(!canceling(s));
    VERIFY(run_and_wait(s, &c) == 1);
    VERIFY(invoked == 3 && !c.owner);
    VERIFY(s->flags == 0x0fffffff && !s->count && s->finished == (int)0x80000000);
    dtor(s);
    storage.intact();
}
static void group_tests() {
    bind_group();
    cycle_group(true);
    cycle_group(false);
    say("UCRT_FH3_TASKS: unstructured constructors, schedule, cancel, wait and reuse\n");
    Group storage;
    duplicate(140, &storage.group);
    storage.intact();
    missing_ref(&storage.group);
    storage.intact();
    missing_value(&storage.group);
    storage.intact();
    suppress_on_unwind(&storage.group);
    storage.intact();
    say("UCRT_FH3_TASKS: unstructured duplicate, missing wait and unwind suppression\n");
}
#endif
#endif
#ifndef TASKS_ONLY
namespace Concurrency {
class invalid_scheduler_policy_key : public std::exception {};
class invalid_scheduler_policy_thread_specification : public std::exception {};
class invalid_scheduler_policy_value : public std::exception {};
class improper_lock : public std::exception {};
} // namespace Concurrency
using Key = Concurrency::invalid_scheduler_policy_key;
using ThreadSpec = Concurrency::invalid_scheduler_policy_thread_specification;
using Value = Concurrency::invalid_scheduler_policy_value;
using Lock = Concurrency::improper_lock;
using Init = void *(*)(void *);
using Command = void (*)(void *);
using Try = bool (*)(void *);
using Timed = bool (*)(void *, unsigned);
using Get = unsigned (*)(const void *, unsigned);
using Set = unsigned (*)(void *, unsigned, unsigned);
using Limits = void (*)(void *, unsigned, unsigned);
static Get get;
static Set set;
static Limits limits;
static constexpr auto key_name = ".?AVinvalid_scheduler_policy_key@Concurrency@@";
static constexpr auto thread_name = ".?AVinvalid_scheduler_policy_thread_specification@Concurrency@@";
static constexpr auto value_name = ".?AVinvalid_scheduler_policy_value@Concurrency@@";
static constexpr auto lock_name = ".?AVimproper_lock@Concurrency@@";
static __declspec(noinline) void invalid_key(void *policy, unsigned key, const char *what, bool getter) {
    try {
        Guard guard;
        if (getter)
            (void)get(policy, key);
        else
            (void)set(policy, key, 1);
        fail(__LINE__);
    } catch (const Value &) {
        fail(__LINE__);
    } catch (const Key &e) {
        check_catch(e, key_name, what, false);
    }
    check_idle(1, 0);
}
static __declspec(noinline) void invalid_value(void *policy, unsigned key, unsigned val, const char *what) {
    unsigned before = get(policy, key);
    try {
        Guard guard;
        if (key == 1)
            limits(policy, 0, 0);
        else
            (void)set(policy, key, val);
        fail(__LINE__);
    } catch (const Key &) {
        fail(__LINE__);
    } catch (Value e) {
        check_catch(e, value_name, what, true);
    }
    check_idle(1, 1);
    VERIFY(get(policy, key) == before);
}
static __declspec(noinline) void invalid_thread(void *policy) {
    try {
        Guard guard;
        limits(policy, 2, 1);
        fail(__LINE__);
    } catch (const Value &) {
        fail(__LINE__);
    } catch (const ThreadSpec &e) {
        check_catch(e, thread_name, "Unknown exception", false);
    }
    check_idle(1, 0);
}

#ifdef CONTEXT_ERRORS
// MSVC 14.16 include/concrt.h and crt/src/concrt/SchedulerBase.cpp and
// ExternalContextBase.cpp. Each catch must release its own throw object.
namespace Concurrency {
class default_scheduler_exists : public std::exception {};
class invalid_oversubscribe_operation : public std::exception {};
class context_self_unblock : public std::exception {};
} // namespace Concurrency
static_assert(sizeof(Concurrency::default_scheduler_exists) == 24);
static_assert(sizeof(Concurrency::invalid_oversubscribe_operation) == 24);
static_assert(sizeof(Concurrency::context_self_unblock) == 24);
using LookupCurrent = void *(*)();
using SetDefault = void (*)(const void *);
using Oversubscribe = void (*)(unsigned char);
using Blocked = unsigned char (*)(const void *);
static SetDefault set_default;
static Oversubscribe oversubscribe;
static Command unblock;
static __declspec(noinline) void context_error(const void *policy, void *context, unsigned which) {
    try {
        Guard guard;
        if (which == 0)
            set_default(policy);
        else if (which == 1)
            oversubscribe(0);
        else
            unblock(context);
        fail(__LINE__);
    } catch (const Concurrency::default_scheduler_exists &e) {
        VERIFY(which == 0);
        check_catch(e, ".?AVdefault_scheduler_exists@Concurrency@@", "Unknown exception", false);
    } catch (const Concurrency::invalid_oversubscribe_operation &e) {
        VERIFY(which == 1);
        check_catch(e, ".?AVinvalid_oversubscribe_operation@Concurrency@@", "Unknown exception", false);
    } catch (const Concurrency::context_self_unblock &e) {
        VERIFY(which == 2);
        check_catch(e, ".?AVcontext_self_unblock@Concurrency@@", "Unknown exception", false);
    } catch (const std::exception &) {
        fail(__LINE__);
    }
    check_idle(1, 0);
}
static void context_checks(void *module, const void *policy) {
    auto current_scheduler =
        (LookupCurrent)GetProcAddress(module, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    auto current_context =
        (LookupCurrent)GetProcAddress(module, "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ");
    set_default = (SetDefault)GetProcAddress(
        module, "?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z");
    oversubscribe = (Oversubscribe)GetProcAddress(module, "?Oversubscribe@Context@Concurrency@@SAX_N@Z");
    VERIFY(current_scheduler && current_context && set_default && oversubscribe);
    void *scheduler = current_scheduler();
    void *context = current_context();
    VERIFY(scheduler && context);
    auto vt = *static_cast<void ***>(context);
    VERIFY(vt && vt[3] && vt[4]);
    unblock = (Command)vt[3];
    auto blocked = (Blocked)vt[4];
    VERIFY(!blocked(context));
    context_error(policy, context, 0);
    VERIFY(get(policy, 1) == 4 && get(policy, 2) == 2);
    VERIFY(current_context() == context && current_scheduler() == scheduler);
    say("UCRT_FH3_TASKS: existing default scheduler protects policy\n");
    oversubscribe(1);
    oversubscribe(0);
    context_error(policy, context, 1);
    oversubscribe(1);
    oversubscribe(1);
    oversubscribe(0);
    oversubscribe(0);
    context_error(policy, context, 1);
    VERIFY(current_context() == context && current_scheduler() == scheduler);
    say("UCRT_FH3_TASKS: unmatched oversubscribe preserves nesting\n");
    for (unsigned i = 0; i < 2; ++i) {
        context_error(policy, context, 2);
        VERIFY(!blocked(context));
        VERIFY(current_context() == context && current_scheduler() == scheduler);
    }
    say("UCRT_FH3_TASKS: self-unblock preserves external context\n");
}
#endif
static void policy_test(void *h) {
    Init init = (Init)GetProcAddress(h, "??0SchedulerPolicy@Concurrency@@QEAA@XZ");
    Command destroy = (Command)GetProcAddress(h, "??1SchedulerPolicy@Concurrency@@QEAA@XZ");
    get = (Get)GetProcAddress(h, "?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z");
    set =
        (Set)GetProcAddress(h, "?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z");
    limits = (Limits)GetProcAddress(h, "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z");
    VERIFY(init && destroy && get && set && limits);
    void *policy = nullptr;
    VERIFY(init(&policy) == &policy && policy);
    limits(&policy, 2, 4);
#ifdef CONTEXT_ERRORS
    context_checks(h, &policy);
#endif
    VERIFY(get(&policy, 1) == 4 && get(&policy, 2) == 2);
    invalid_key(&policy, 10, "Invalid policy", true);
    invalid_key(&policy, 10, "Invalid policy", false);
    invalid_key(&policy, 1, "MaxConcurrency", false);
    invalid_key(&policy, 2, "MinConcurrency", false);
    invalid_value(&policy, 0, 1, "SchedulerKind");
    invalid_value(&policy, 1, 0, "MaxConcurrency");
    invalid_value(&policy, 3, 0, "TargetOversubscriptionFactor");
    invalid_value(&policy, 6, 9, "ContextPriority");
    invalid_value(&policy, 7, 2, "SchedulingProtocol");
    invalid_value(&policy, 8, 2, "SchedulingProtocol");
    invalid_value(&policy, 9, 2, "SchedulingProtocol");
    invalid_thread(&policy);
    VERIFY(get(&policy, 1) == 4 && get(&policy, 2) == 2);
    destroy(&policy);
}
static __declspec(noinline) void repeat(void *object, Command command, Timed timed, const char *what) {
    try {
        Guard guard;
        if (timed)
            (void)timed(object, 50);
        else
            command(object);
        fail(__LINE__);
    } catch (const Value &) {
        fail(__LINE__);
    } catch (const Lock &e) {
        check_catch(e, lock_name, what, false);
    }
    check_idle(1, 0);
}
static void lock_test(void *h, bool writer) {
    Init init = (Init)GetProcAddress(h, writer ? "??0reader_writer_lock@Concurrency@@QEAA@XZ"
                                               : "??0critical_section@Concurrency@@QEAA@XZ");
    Command destroy = (Command)GetProcAddress(h, writer ? "??1reader_writer_lock@Concurrency@@QEAA@XZ"
                                                        : "??1critical_section@Concurrency@@QEAA@XZ");
    Command lock = (Command)GetProcAddress(h, writer ? "?lock@reader_writer_lock@Concurrency@@QEAAXXZ"
                                                     : "?lock@critical_section@Concurrency@@QEAAXXZ");
    Command unlock = (Command)GetProcAddress(h, writer ? "?unlock@reader_writer_lock@Concurrency@@QEAAXXZ"
                                                       : "?unlock@critical_section@Concurrency@@QEAAXXZ");
    Try attempt = (Try)GetProcAddress(h, writer ? "?try_lock@reader_writer_lock@Concurrency@@QEAA_NXZ"
                                                : "?try_lock@critical_section@Concurrency@@QEAA_NXZ");
    VERIFY(init && destroy && lock && unlock && attempt);
    alignas(16) unsigned char object[256];
    VERIFY(init(object) == object);
    lock(object);
    repeat(object, lock, nullptr, "Already locked");
    if (writer) {
        Command read = (Command)GetProcAddress(h, "?lock_read@reader_writer_lock@Concurrency@@QEAAXXZ");
        VERIFY(read);
        repeat(object, read, nullptr, "Already locked as writer");
    } else {
        Timed timed = (Timed)GetProcAddress(h, "?try_lock_for@critical_section@Concurrency@@QEAA_NI@Z");
        VERIFY(timed);
        repeat(object, nullptr, timed, "Already locked");
    }
    unlock(object);
    VERIFY(attempt(object));
    unlock(object);
    destroy(object);
}
static void policy_and_lock_tests() {
    void *h = LoadLibraryA("concrt140.dll");
    VERIFY(h);
    policy_test(h);
    say("UCRT_FH3_TASKS: policy validation, state and typed messages\n");
    lock_test(h, false);
    lock_test(h, true);
    say("UCRT_FH3_TASKS: recursive lock diagnostics and release\n");
}
#endif
#if defined(CONTAINERS) || defined(AGENTS) || defined(TASK_RESOURCES)
namespace std {
class logic_error : public exception {};
} // namespace std
#endif
#if defined(AGENTS) || defined(TASK_RESOURCES)
namespace std {
class invalid_argument : public logic_error {};
} // namespace std
#endif
#ifdef TASK_RESOURCES
// Only invalid calls are made. No process, thread or scheduler affinity
// is changed by this fixture. The signatures follow Win64 concrt140.spec.
namespace Concurrency {
class invalid_operation : public std::exception {};
} // namespace Concurrency
struct Affinity {
    Address mask;
    unsigned short group, reserved[3];
};
static_assert(sizeof(Affinity) == 16);
using SetMask = void (*)(Address);
using SetGroups = void (*)(unsigned short, Affinity *);
static SetMask set_mask;
static SetGroups set_groups;
static __declspec(noinline) void resource_failure(unsigned which, const char *reason) {
    const Address mask = which == 3 ? 0 : 1;
    const unsigned short group = which == 4 ? 0xffff : 0;
    Affinity request = {mask, group, {0, 0, 0}};
    try {
        Guard guard;
        if (which == 0 || which == 5)
            set_mask(which == 0 ? 0 : 1);
        else
            set_groups(which == 1 ? 0 : 1, which == 2 ? nullptr : &request);
        fail(__LINE__);
    } catch (const Concurrency::invalid_operation &e) {
        VERIFY(!reason && which >= 5);
        check_catch(e, ".?AVinvalid_operation@Concurrency@@", "Unknown exception", false);
    } catch (std::invalid_argument e) {
        VERIFY(reason && which < 5);
        check_catch(e, ".?AVinvalid_argument@std@@", reason, true);
    }
    check_idle(1, reason != nullptr);
    VERIFY(request.mask == mask && request.group == group);
    for (unsigned i = 0; i < 3; ++i)
        VERIFY(!request.reserved[i]);
}
static void resource_checks() {
    void *h = LoadLibraryA("concrt140.dll");
    VERIFY(h);
    using Get = void *(*)();
    auto get = (Get)GetProcAddress(h, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    set_mask = (SetMask)GetProcAddress(h, "?set_task_execution_resources@Concurrency@@YAX_K@Z");
    set_groups = (SetGroups)GetProcAddress(
        h, "?set_task_execution_resources@Concurrency@@YAXGPEAU_GROUP_AFFINITY@@@Z");
    VERIFY(get && set_mask && set_groups);
    resource_failure(0, "dwAffinityMask");
    resource_failure(1, "count");
    for (unsigned i = 2; i < 5; ++i)
        resource_failure(i, "pGroupAffinity");
    say("UCRT_FH3_TASKS: task resource argument errors preserve inputs\n");
    void *scheduler = get();
    VERIFY(scheduler);
    resource_failure(5, nullptr);
    VERIFY(get() == scheduler);
    resource_failure(6, nullptr);
    VERIFY(get() == scheduler);
    say("UCRT_FH3_TASKS: active scheduler rejects task resource changes\n");
}
#endif
#ifdef AGENTS
// ABI and exception types from MSVC 14.16 include/{agents,concrt}.h
// and the invalid-argument cases from crt/src/concrt/Agent.cpp.
namespace Concurrency {
class operation_timed_out : public std::exception {};
} // namespace Concurrency
using AgentWait = int (*)(void *, unsigned);
using WaitAll = void (*)(Address, void **, int *, unsigned);
using WaitOne = void (*)(Address, void **, int *, Address *, unsigned);
static AgentWait wait_single;
static WaitAll wait_all;
static WaitOne wait_one;
static __declspec(noinline) void agent_failure(void *agent, unsigned kind, unsigned invalid) {
    void *items[2] = {agent, nullptr};
    int result[2] = {-55, -77};
    Address index = 0xabababab35353535;
    void **list = invalid == 1 ? nullptr : items;
    Address count = invalid == 2 ? 2 : 1;
    try {
        Guard guard;
        if (kind == 0)
            (void)wait_single(invalid ? nullptr : agent, 0);
        else if (kind == 1)
            wait_all(count, list, result, 0);
        else if (kind == 2)
            wait_one(count, list, result, &index, 0);
        else
            wait_all(1, items, nullptr, 0);
        fail(__LINE__);
    } catch (const Concurrency::operation_timed_out &e) {
        VERIFY(!invalid);
        check_catch(e, ".?AVoperation_timed_out@Concurrency@@", "Unknown exception", false);
    } catch (std::invalid_argument e) {
        VERIFY(invalid);
        check_catch(e, ".?AVinvalid_argument@std@@", kind == 0 ? "pAgent" : "pAgents", true);
    }
    check_idle(1, invalid != 0);
    VERIFY(result[0] == -55 && result[1] == -77 && index == 0xabababab35353535);
}
static __declspec(noinline) void agent_tests() {
    using InitAgent = void *(*)(void *);
    using CancelAgent = bool (*)(void *);
    using DestroyAgent = void (*)(void *);
    void *h = LoadLibraryA("concrt140.dll");
    VERIFY(h);
    auto init = (InitAgent)GetProcAddress(h, "??0agent@Concurrency@@QEAA@XZ");
    auto cancel = (CancelAgent)GetProcAddress(h, "?cancel@agent@Concurrency@@QEAA_NXZ");
    auto destroy = (DestroyAgent)GetProcAddress(h, "??1agent@Concurrency@@UEAA@XZ");
    wait_single = (AgentWait)GetProcAddress(h, "?wait@agent@Concurrency@@SA?AW4agent_status@2@PEAV12@I@Z");
    wait_all =
        (WaitAll)GetProcAddress(h, "?wait_for_all@agent@Concurrency@@SAX_KPEAPEAV12@PEAW4agent_status@2@I@Z");
    wait_one = (WaitOne)GetProcAddress(
        h, "?wait_for_one@agent@Concurrency@@SAX_KPEAPEAV12@AEAW4agent_status@2@AEA_KI@Z");
    VERIFY(init && cancel && destroy && wait_single && wait_all && wait_one);
    struct alignas(16) Storage {
        Address before[2];
        unsigned char object[2048];
        Address after;
    } slot;
    slot.before[1] = 0x1212121212121212;
    slot.after = 0x3434343434343434;
    void *agent = slot.object;
    VERIFY(init(agent) == agent);
    for (unsigned mode = 0; mode < 4; ++mode)
        agent_failure(agent, mode, 0);
    say("UCRT_FH3_TASKS: agent timeout catches preserve result storage\n");
    agent_failure(agent, 0, 1);
    for (unsigned mode = 1; mode <= 2; ++mode) {
        agent_failure(agent, mode, 1);
        agent_failure(agent, mode, 2);
    }
    say("UCRT_FH3_TASKS: invalid agent and agent arrays throw invalid_argument\n");
    VERIFY(cancel(agent));
    VERIFY(wait_single(agent, 0) == 4);
    int status = -1;
    Address index = ~Address(0);
    wait_all(1, &agent, &status, 0);
    VERIFY(status == 4);
    status = -2;
    wait_one(1, &agent, &status, &index, 0);
    VERIFY(status == 4 && index == 0);
    destroy(agent);
    VERIFY(slot.before[1] == 0x1212121212121212 && slot.after == 0x3434343434343434);
    say("UCRT_FH3_TASKS: agent cancellation remains observable after exceptions\n");
}
#endif
#if defined(CONTAINERS) || defined(ALLOCATIONS)
namespace std {
class bad_alloc : public exception {};
} // namespace std
#endif
#ifdef ALLOCATIONS
using Allocate = void *(*)(Address);
using AllocateArray = void *(*)(Address, Address, void *);
static __declspec(noinline) void allocation_failure(Allocate one, AllocateArray array) {
    try {
        Guard guard;
        if (array)
            (void)array(~Address(0), 2, nullptr);
        else
            (void)one(~Address(0));
        fail(__LINE__);
    } catch (const std::bad_alloc &e) {
        check_catch(e, ".?AVbad_alloc@std@@", "bad allocation", false);
    }
    check_idle(1, 0);
}
static void allocation_tests(const char *dll, bool test_single) {
    void *h = LoadLibraryA(dll);
    VERIFY(h);
    if (test_single) {
        Allocate one = (Allocate)GetProcAddress(h, "?Alloc@Concurrency@@YAPEAX_K@Z");
        VERIFY(one);
        allocation_failure(one, nullptr);
    }
    AllocateArray array =
        (AllocateArray)GetProcAddress(h, "?NFS_Allocate@details@Concurrency@@YAPEAX_K0PEAX@Z");
    VERIFY(array);
    allocation_failure(nullptr, array);
    say("UCRT_FH3_TASKS: size overflow throws std::bad_alloc\n");
}
#endif
#ifdef CONTAINERS
// Wine 12.0-rc2 dlls/concrt140/{details.c,concrt140.c}.
// Copyright 2010 and 2021 Piotr Caban for CodeWeavers, LGPL-2.1-or-later.
namespace std {
class runtime_error : public exception {};
class range_error : public runtime_error {};
class out_of_range : public logic_error {};
} // namespace std
using QueueThrow = void (*)(const void *);
using VectorThrow = void (*)(const void *, Address);
static __declspec(noinline) void queue_failure(QueueThrow action, const void *obj) {
    try {
        Guard guard;
        action(obj);
        fail(__LINE__);
    } catch (const std::bad_alloc &e) {
        check_catch(e, ".?AVbad_alloc@std@@", "bad allocation", false);
    }
    check_idle(1, 0);
}
static __declspec(noinline) void vector_failure(VectorThrow action, const void *obj, Address code) {
    try {
        Guard guard;
        action(obj, code);
        fail(__LINE__);
    } catch (const std::out_of_range &e) {
        VERIFY(code == 0 || code == 1);
        check_catch(e, ".?AVout_of_range@std@@",
                    code == 0 ? "Index out of range" : "Index out of segments table range", false);
        VERIFY(dynamic_cast<const std::logic_error *>(&e) != nullptr);
    } catch (std::range_error e) {
        VERIFY(code == 2);
        check_catch(e, ".?AVrange_error@std@@", "Index is inside segment which failed to be allocated", true);
    }
    check_idle(1, code == 2);
}
static __declspec(noinline) void range_slice(VectorThrow action, const void *obj) {
    try {
        Guard guard;
        action(obj, 2);
        fail(__LINE__);
    } catch (std::runtime_error e) {
        check_catch(e, ".?AVruntime_error@std@@", "Index is inside segment which failed to be allocated",
                    true);
    }
    check_idle(1, 1);
}
static void container_tests(const char *dll) {
    void *h = LoadLibraryA(dll);
    VERIFY(h);
    QueueThrow queue = (QueueThrow)GetProcAddress(
        h, "?_Internal_throw_exception@_Concurrent_queue_base_v4@details@Concurrency@@IEBAXXZ");
    VectorThrow vector = (VectorThrow)GetProcAddress(
        h, "?_Internal_throw_exception@_Concurrent_vector_base_v4@details@Concurrency@@IEBAX_K@Z");
    VERIFY(queue && vector);
    alignas(16) unsigned char object[256];
    object[0] = 0xa5;
    object[255] = 0x5a;
    queue_failure(queue, object);
    for (Address code = 0; code < 3; ++code)
        vector_failure(vector, object, code);
    range_slice(vector, object);
    vector(object, 3);
    vector(object, Address(1) << 32);
    VERIFY(object[0] == 0xa5 && object[255] == 0x5a);
    VERIFY(!__uncaught_exception() && !*__current_exception());
    say("UCRT_FH3_TASKS: queue/vector typed errors, slicing and full-width codes\n");
}
#endif
#ifdef SCHEDULER
namespace Concurrency {
class improper_scheduler_attach : public std::exception {};
class improper_scheduler_detach : public std::exception {};
} // namespace Concurrency
using GetScheduler = void *(*)();
using Attach = void (*)(void *);
using Detach = void (*)();
static __declspec(noinline) void bad_detach(Detach detach) {
    try {
        Guard guard;
        detach();
        fail(__LINE__);
    } catch (const Concurrency::improper_scheduler_attach &) {
        fail(__LINE__);
    } catch (const Concurrency::improper_scheduler_detach &e) {
        check_catch(e, ".?AVimproper_scheduler_detach@Concurrency@@", "Unknown exception", false);
    }
    check_idle(1, 0);
}
static __declspec(noinline) void bad_attach(void *current) {
    void **vt = *static_cast<void ***>(current);
    VERIFY(vt && vt[7]);
    auto attach = reinterpret_cast<Attach>(vt[7]);
    try {
        Guard guard;
        attach(current);
        fail(__LINE__);
    } catch (const Concurrency::improper_scheduler_detach &) {
        fail(__LINE__);
    } catch (const Concurrency::improper_scheduler_attach &e) {
        check_catch(e, ".?AVimproper_scheduler_attach@Concurrency@@", "Unknown exception", false);
    }
    check_idle(1, 0);
}
static void scheduler_checks() {
    void *h = LoadLibraryA("concrt140.dll");
    VERIFY(h);
    GetScheduler get =
        (GetScheduler)GetProcAddress(h, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ");
    Detach detach = (Detach)GetProcAddress(h, "?Detach@CurrentScheduler@Concurrency@@SAXXZ");
    VERIFY(get && detach);
    bad_detach(detach);
    void *current = get();
    VERIFY(current);
    bad_attach(current);
    VERIFY(get() == current);
    bad_detach(detach);
    VERIFY(get() == current);
    say("UCRT_FH3_TASKS: scheduler attach/detach errors preserve current context\n");
}
#endif
extern "C" void anchor_info();
extern "C" void entry() {
    anchor_info();
#ifdef TASK_RESOURCES
    resource_checks();
#endif
#ifdef AGENTS
    agent_tests();
#endif
#ifdef SCHEDULER
    scheduler_checks();
#endif
#ifdef ALLOCATIONS
    allocation_tests("concrt140.dll", true);
#ifdef LEGACY_CONTAINERS
    allocation_tests("msvcp100.dll", false);
    allocation_tests("msvcp110.dll", false);
    allocation_tests("msvcp120.dll", false);
#endif
#endif
#ifdef CONTAINERS
    container_tests("concrt140.dll");
#ifdef LEGACY_CONTAINERS
    container_tests("msvcp100.dll");
    container_tests("msvcp110.dll");
    container_tests("msvcp120.dll");
#endif
#endif
#ifndef TASKS_ONLY
    policy_and_lock_tests();
#endif
#ifndef POLICY_ONLY
#ifdef UNSTRUCTURED_TASKS
    group_tests();
#endif
#ifndef CONCRT_ONLY
    test("msvcr120.dll");
#endif
#ifdef LEGACY_DUPLICATES
    bind("msvcr100.dll", 100);
    duplicate(100);
    bind("msvcr110.dll", 110);
    duplicate(110);
    say("UCRT_FH3_TASKS: VC100 and VC110 duplicates\n");
#endif
#ifndef LEGACY_ONLY
    test("concrt140.dll");
#endif

#endif
    say("UCRT_FH3_TASKS: PASS ALL\n");
    ExitProcess(0);
}
#endif
