// Compile twice with build_fh3_ep.sh to supply a real type_info vtable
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
#ifdef MESSAGE_BOUNDARY
__declspec(dllimport) void *VirtualAlloc(void *, Address, DWORD, DWORD);
__declspec(dllimport) int VirtualProtect(void *, Address, DWORD, DWORD *);
__declspec(dllimport) int VirtualFree(void *, Address, DWORD);
#endif
#ifdef THREAD_EP
__declspec(dllimport) void *CreateThread(void *, Address, DWORD (*)(void *), void *, DWORD, DWORD *);
__declspec(dllimport) DWORD GetCurrentThreadId();
__declspec(dllimport) int GetExitCodeThread(void *, DWORD *);
__declspec(dllimport) DWORD WaitForSingleObject(void *, DWORD);
__declspec(dllimport) int CloseHandle(void *);
#endif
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
    char text[] = "UCRT_FH3_EP: FAIL line 000\n";
    text[23] = '0' + (line / 100) % 10;
    text[24] = '0' + (line / 10) % 10;
    text[25] = '0' + line % 10;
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
class bad_alloc : public exception {};
class logic_error : public exception {};
class out_of_range : public logic_error {};
class bad_cast : public exception {};
class bad_typeid : public exception {};
__declspec(dllimport) void _Xbad_alloc();
__declspec(dllimport) void _Xout_of_range(const char *);
} // namespace std
static_assert(sizeof(std::exception) == 24);
static_assert(sizeof(std::out_of_range) == 24);
struct Guard {
    ~Guard() noexcept {
        VERIFY(__uncaught_exception());
        ++guards;
    }
};
// The public exception_ptr ABI is an opaque pointer pair. The instrumented
// guest also validates record identity, payload separation and ownership.
struct EP {
    Record *record;
    unsigned *control;
};
#pragma pack(push, 1)
struct Packed {
    unsigned char lead;
    EP ep;
    unsigned char tail;
};
#pragma pack(pop)
static_assert(sizeof(EP) == 16 && sizeof(Packed) == 18);
using Unary = void (*)(EP *);
using ConstUnary = void (*)(const EP *);
using Binary = void (*)(EP *, const EP *);
using Capture = void (*)(EP *, const void *, const void *);
using Swap = void (*)(EP *, EP *);
using Valid = bool (*)(const EP *);
using Equal = bool (*)(const EP *, const EP *);
static Unary create, release, current;
static ConstUnary again;
static Binary copy, assign;
static Capture capture;
static Swap exchange;
static Valid valid;
static Equal equal;
static void bind(const char *dll) {
    void *h = LoadLibraryA(dll);
    VERIFY(h);
    create = (Unary)GetProcAddress(h, "?__ExceptionPtrCreate@@YAXPEAX@Z");
    current = (Unary)GetProcAddress(h, "?__ExceptionPtrCurrentException@@YAXPEAX@Z");
    release = (Unary)GetProcAddress(h, "?__ExceptionPtrDestroy@@YAXPEAX@Z");
    again = (ConstUnary)GetProcAddress(h, "?__ExceptionPtrRethrow@@YAXPEBX@Z");
    copy = (Binary)GetProcAddress(h, "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z");
    assign = (Binary)GetProcAddress(h, "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z");
    capture = (Capture)GetProcAddress(h, "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z");
    exchange = (Swap)GetProcAddress(h, "?__ExceptionPtrSwap@@YAXPEAX0@Z");
    valid = (Valid)GetProcAddress(h, "?__ExceptionPtrToBool@@YA_NPEBX@Z");
    equal = (Equal)GetProcAddress(h, "?__ExceptionPtrCompare@@YA_NPEBX0@Z");
    VERIFY(create && current && release && again && copy && assign && capture && exchange && valid && equal);
}
static volatile int living, copies, destroyed;
struct Sample {
    unsigned first, second;
    Sample() noexcept : first(101), second(125) {
        ++living;
    }
    Sample(const Sample &other) noexcept : first(other.first), second(other.second) {
        VERIFY(first == 101 && second == 125);
        ++living;
        ++copies;
    }
    ~Sample() noexcept {
        VERIFY(first == 101 && second == 125);
        ++destroyed;
        --living;
    }
};
static const void *payload(const EP &ep) {
    VERIFY(valid(&ep) && ep.record && ep.control && *ep.control);
    VERIFY(ep.record->code == 0xe06d7363 && ep.record->count == 4 && ep.record->info[2]);
    auto ptr = (const void *)ep.record->info[1];
    VERIFY(owned(ptr));
    return ptr;
}
static Record *active(const void *object) {
    VERIFY(!__uncaught_exception() && *__current_exception_context());
    Record *rec = *__current_exception();
    VERIFY(rec && rec->code == 0xe06d7363 && rec->count == 4 && rec->info[2]);
    VERIFY(rec->info[1] == (Address)object && !_IsExceptionObjectToBeDestroyed(object));
    return rec;
}
static void idle(unsigned cleanups) {
    VERIFY(!__uncaught_exception() && !*__current_exception() && !*__current_exception_context());
    VERIFY(guards == cleanups);
    guards = 0;
}
static __declspec(noinline) void guest_capture(EP *x, EP *y) {
    try {
        Guard guard;
        throw Sample();
    } catch (const Sample &obj) {
        Record *rec = active(&obj);
        VERIFY(living == 1 && copies == 0 && destroyed == 0);
        current(x);
        capture(y, &obj, (const void *)rec->info[2]);
        VERIFY(payload(*x) != &obj && payload(*y) != &obj && payload(*x) != payload(*y));
        VERIFY(x->record != rec && y->record != rec);
        VERIFY(x->record->info[3] == rec->info[3] && y->record->info[3] == rec->info[3]);
        VERIFY(living == 3 && copies == 2 && !equal(x, y));
    }
}
static __declspec(noinline) void guest_rethrow(const EP *ep) {
    const void *saved = payload(*ep);
    const void *transient = nullptr;
    int count = copies;
    try {
        Guard guard;
        again(ep);
        fail(__LINE__);
    } catch (const Sample &obj) {
        active(&obj);
        VERIFY(saved != &obj && owned(&obj) && obj.first == 101 && obj.second == 125);
        VERIFY(living == 2 && copies == count + 1 && *ep->control == 1);
        transient = &obj;
    }
    idle(1);
    VERIFY(living == 1 && !owned(transient) && payload(*ep) == saved);
}
static __declspec(noinline) void guest_proof() {
    EP x, y, z, empty;
    create(&x);
    create(&y);
    current(&empty);
    VERIFY(!valid(&empty) && equal(&x, &empty));
    living = copies = destroyed = 0;
    guest_capture(&x, &y);
    idle(1);
    VERIFY(living == 2 && copies == 2 && destroyed == 1);
    const void *old = payload(y), *saved = payload(x);
    copy(&z, &x);
    VERIFY(equal(&z, &x) && *x.control == 2);
    assign(&y, &z);
    VERIFY(!owned(old) && living == 1 && destroyed == 2 && *x.control == 3);
    assign(&y, &y);
    VERIFY(*x.control == 3 && equal(&y, &x));
    exchange(&empty, &x);
    VERIFY(!valid(&x) && equal(&empty, &y));
    release(&x);
    release(&y);
    release(&z);
    VERIFY(*empty.control == 1 && payload(empty) == saved);
    guest_rethrow(&empty);
    guest_rethrow(&empty);
    release(&empty);
    VERIFY(!living && copies == 4 && destroyed == 5 && !owned(saved));
}
static const char *native_message(const void *p) {
    auto e = (const std::out_of_range *)p;
    VERIFY(owned(e) && owned(e->what()) && eq(e->what(), "held diagnostic"));
    VERIFY(eq((const char *)&typeid(*e) + 16, ".?AVout_of_range@std@@"));
    return e->what();
}
static __declspec(noinline) void native_capture(EP *x, EP *y) {
    try {
        Guard guard;
        std::_Xout_of_range("held diagnostic");
        fail(__LINE__);
    } catch (const std::out_of_range &obj) {
        Record *rec = active(&obj);
        original = &obj;
        original_msg = native_message(&obj);
        current(x);
        capture(y, &obj, (const void *)rec->info[2]);
        VERIFY(payload(*x) != payload(*y) && !equal(x, y));
        auto m1 = native_message(payload(*x)), m2 = native_message(payload(*y));
        VERIFY(m1 != m2 && m1 != original_msg && m2 != original_msg);
        VERIFY(x->record->info[3] == rec->info[3] && y->record->info[3] == rec->info[3]);
    }
}
static __declspec(noinline) void native_rethrow(const EP *ep) {
    const void *saved = payload(*ep), *transient = nullptr;
    const char *msg = native_message(saved), *tmp = nullptr;
    try {
        Guard guard;
        again(ep);
        fail(__LINE__);
    } catch (const std::logic_error &obj) {
        active(&obj);
        VERIFY(saved != &obj && native_message(&obj) != msg);
        transient = &obj;
        tmp = obj.what();
    }
    idle(1);
    VERIFY(!owned(transient) && !owned(tmp));
    VERIFY(payload(*ep) == saved && native_message(saved) == msg);
}
static __declspec(noinline) void native_proof() {
    EP x, y;
    create(&x);
    create(&y);
    native_capture(&x, &y);
    idle(1);
    VERIFY(!owned(original) && !owned(original_msg));
    auto a = payload(x), b = payload(y);
    auto ma = native_message(a), mb = native_message(b);
    native_rethrow(&x);
    native_rethrow(&y);
    release(&x);
    VERIFY(!owned(a) && !owned(ma) && owned(b) && owned(mb));
    // The object and ThrowInfo can themselves be owned by the destination.
    capture(&y, b, (const void *)y.record->info[2]);
    VERIFY(!owned(b) && !owned(mb));
    auto c = payload(y);
    auto mc = native_message(c);
    native_rethrow(&y);
    release(&y);
    VERIFY(!owned(c) && !owned(mc) && !destructors);
}
static void packed_proof() {
    Packed p;
    p.lead = 0xa5;
    p.tail = 0x5a;
    create(&p.ep);
    VERIFY(!valid(&p.ep));
    release(&p.ep);
    VERIFY(p.lead == 0xa5 && p.tail == 0x5a);
}
#ifdef MESSAGE_BOUNDARY
static __declspec(noinline) void diagnostic(char *source, const char *expected) {
    const void *msg = nullptr, *owner = nullptr;
    try {
        Guard guard;
        std::_Xout_of_range(source);
        fail(__LINE__);
    } catch (const std::out_of_range &object) {
        active(&object);
        owner = &object;
        msg = object.what();
        VERIFY(owned(owner) && owned(msg) && msg != source);
        source[0] = '?';
        VERIFY(eq(object.what(), expected));
    }
    idle(1);
    VERIFY(!owned(msg) && !owned(owner));
}
static void message_proof() {
    char *region = (char *)VirtualAlloc(nullptr, 0x8000, 0x3000, 4);
    VERIFY(region);
    char *end = region + 0x4000;
    DWORD previous = 0;
    VERIFY(VirtualProtect(end, 0x4000, 1, &previous));
    end[-3] = (char)0xfe;
    end[-2] = 'A';
    end[-1] = 0;
    diagnostic(end - 3, "\xfe"
                        "A");
    end[-1] = 0;
    diagnostic(end - 1, "");
    VERIFY(VirtualProtect(end, 0x4000, previous, &previous));
    VERIFY(VirtualFree(region, 0, 0x8000));
}
#endif
#ifdef THREAD_EP
struct Transfer {
    DWORD owner, receiver;
    Record **owner_record;
    void **owner_context;
    EP guest, guest_alias, native, native_alias;
};
// The producer drops its local reference before handing two aliases of
// each record to the consumer. No operation touches a pair concurrently.
static __declspec(noinline) void prepare_transfer(Transfer &t) {
    idle(0);
    living = copies = destroyed = 0;
    EP first, second;
    create(&first);
    create(&second);
    guest_capture(&first, &second);
    idle(1);
    const void *other = payload(second);
    release(&second);
    VERIFY(!owned(other) && living == 1 && copies == 2 && destroyed == 2);
    copy(&t.guest, &first);
    copy(&t.guest_alias, &first);
    VERIFY(*first.control == 3);
    release(&first);
    VERIFY(*t.guest.control == 2);
    create(&first);
    create(&second);
    native_capture(&first, &second);
    idle(1);
    VERIFY(!owned(original) && !owned(original_msg));
    other = payload(second);
    const char *msg = native_message(other);
    release(&second);
    VERIFY(!owned(other) && !owned(msg));
    copy(&t.native, &first);
    copy(&t.native_alias, &first);
    VERIFY(*first.control == 3);
    release(&first);
    VERIFY(*t.native.control == 2);
}
static __declspec(noinline) void receive_transfer(Transfer &t) {
    idle(0);
    VERIFY(equal(&t.guest, &t.guest_alias) && equal(&t.native, &t.native_alias));
    const void *saved = payload(t.guest);
    const void *native = payload(t.native);
    const char *msg = native_message(native);
    release(&t.guest_alias);
    release(&t.native);
    VERIFY(*t.guest.control == 1 && *t.native_alias.control == 1);
    VERIFY(owned(saved) && owned(native) && owned(msg));
    guest_rethrow(&t.guest);
    release(&t.guest);
    VERIFY(!owned(saved) && !living && copies == 3 && destroyed == 4);
    native_rethrow(&t.native_alias);
    release(&t.native_alias);
    VERIFY(!owned(native) && !owned(msg) && !destructors);
    idle(0);
}
static DWORD worker(void *data) {
    Transfer &t = *(Transfer *)data;
    t.receiver = GetCurrentThreadId();
    VERIFY(t.receiver != t.owner);
    VERIFY(t.owner_record != __current_exception() && t.owner_context != __current_exception_context());
    receive_transfer(t);
    prepare_transfer(t);
    return 57;
}
static void thread_proof() {
    Transfer t;
    t.owner = GetCurrentThreadId();
    t.receiver = 0;
    t.owner_record = __current_exception();
    t.owner_context = __current_exception_context();
    prepare_transfer(t);
    DWORD id = 0, exit_code = 0;
    void *thread = CreateThread(nullptr, 0, worker, &t, 0, &id);
    VERIFY(thread && WaitForSingleObject(thread, 10000) == 0);
    VERIFY(GetExitCodeThread(thread, &exit_code) && exit_code == 57 && CloseHandle(thread));
    VERIFY(t.receiver == id && id != t.owner);
    VERIFY(t.owner_record == __current_exception() && t.owner_context == __current_exception_context());
    receive_transfer(t);
}
#endif
static void run(const char *dll) {
    bind(dll);
    packed_proof();
    guest_proof();
    say("UCRT_FH3_EP: guest copies, assignment, cross-catch and destructor counts\n");
    native_proof();
    say("UCRT_FH3_EP: native deep capture, replay and final release\n");
#ifdef THREAD_EP
    thread_proof();
    say("UCRT_FH3_EP: cross-thread guest and native replay, aliases and final release\n");
#endif
}
extern "C" void anchor_info();
extern "C" void entry() {
    anchor_info();
#ifdef MESSAGE_BOUNDARY
    message_proof();
    say("UCRT_FH3_EP: byte-preserving native diagnostic at final readable byte\n");
#endif
    run("msvcp140.dll");
#ifdef LEGACY_EP
    run("msvcr110.dll");
    run("msvcr120.dll");
#endif
    say("UCRT_FH3_EP: PASS ALL\n");
    ExitProcess(0);
}
#endif
