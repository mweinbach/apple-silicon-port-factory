// Freestanding MSVC x64 guest. Clang emits all throw, catch, unwind and
// type metadata. No C++ or Windows SDK headers, host shim or test framework.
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
__declspec(dllimport) Record **__current_exception();
__declspec(dllimport) void **__current_exception_context();
__declspec(dllimport) unsigned char __uncaught_exception();
__declspec(dllimport) int _IsExceptionObjectToBeDestroyed(const void *);
}
template <unsigned N> void say(const char (&s)[N]) {
    DWORD n = 0;
    if (!WriteFile(GetStdHandle((DWORD)-11), s, N - 1, &n, nullptr) || n != N - 1)
        ExitProcess(251);
}
__declspec(noreturn) __declspec(noinline) void fail(int line) {
    char text[] = "VCRT_FH3_NESTED: FAIL line 000\n";
    text[sizeof(text) - 5] = '0' + (line / 100) % 10;
    text[sizeof(text) - 4] = '0' + (line / 10) % 10;
    text[sizeof(text) - 3] = '0' + line % 10;
    say(text);
    ExitProcess(line);
}
#define VERIFY(x)           \
    do {                    \
        if (!(x))           \
            fail(__LINE__); \
    } while (0)

// The compiler-generated descriptors refer to this vftable. The guest
// never calls operator delete on a static descriptor.
class type_info {
  public:
    virtual ~type_info() noexcept = default;
    static void operator delete(void *) noexcept {
        fail(__LINE__);
    }
};
static const void *volatile keep;
static volatile int live, copied, stage;
static const void *volatile original;
struct Wrong {
    unsigned wrong;
};
struct Root {
    int value;
    explicit Root(int v) noexcept : value(v) {
        ++live;
    }
    Root(const Root &other) noexcept : value(other.value) {
        ++live;
        ++copied;
    }
    ~Root() noexcept {
        --live;
    }
};
struct Leaf : Root {
    int marker;
    Leaf() noexcept : Root(42), marker(93) {}
    Leaf(const Leaf &other) noexcept : Root(other), marker(other.marker) {}
};
struct Guard {
    int next;
    ~Guard() noexcept {
        VERIFY(__uncaught_exception());
        VERIFY(stage + 1 == next);
        stage = next;
    }
};
struct Second {
    int id;
    explicit Second(int value) noexcept : id(value) {
        ++live;
    }
    Second(const Second &other) noexcept : id(other.id) {
        ++live;
        ++copied;
    }
    ~Second() noexcept {
        --live;
    }
};
static Record *volatile saved;
static void *volatile saved_context;
static void active(const void *ptr) {
    Record *r = *__current_exception();
    VERIFY(!__uncaught_exception() && *__current_exception_context());
    VERIFY(r && r->code == 0xe06d7363 && r->count == 4 && r->info[2]);
    VERIFY((const void *)r->info[1] == ptr && !_IsExceptionObjectToBeDestroyed(ptr));
}
static __declspec(noinline) void nested(bool replace) {
    try {
        try {
            Guard first{1};
            throw Leaf();
        } catch (const Root &outer) {
            VERIFY(stage == 1 && live == 1 && outer.value == 42);
            active(&outer);
            saved = *__current_exception();
            saved_context = *__current_exception_context();
            original = &outer;
            stage = 2;
            Guard outer_exit{7};
            try {
                Guard inner_exit{3};
                throw Second(73);
            } catch (const Wrong &) {
                fail(__LINE__);
            } catch (const Second &inner) {
                VERIFY(stage == 3 && live == 2 && inner.id == 73);
                active(&inner);
                VERIFY(saved != *__current_exception() && saved_context != *__current_exception_context());
                VERIFY(saved->info[1] == (Address)original && !_IsExceptionObjectToBeDestroyed(original));
                stage = 4;
            }
            VERIFY(stage == 4 && live == 1 && outer.value == 42);
            VERIFY(saved == *__current_exception() && saved_context == *__current_exception_context());
            active(&outer);
            stage = 5;
            Guard next{6};
            if (replace)
                throw Second(96);
            throw;
        }
    } catch (const Leaf &first) {
        VERIFY(!replace && stage == 7 && live == 1 && &first == original);
        VERIFY(first.marker == 93 && first.value == 42);
        active(&first);
        stage = 8;
    } catch (const Second &other) {
        VERIFY(replace && stage == 7 && live == 1 && other.id == 96);
        VERIFY(_IsExceptionObjectToBeDestroyed(original));
        active(&other);
        stage = 8;
    }
}
static void one(bool replace) {
    stage = live = copied = 0;
    saved = nullptr;
    saved_context = nullptr;
    original = nullptr;
    nested(replace);
    VERIFY(stage == 8 && !live && !copied && !__uncaught_exception());
    VERIFY(original && _IsExceptionObjectToBeDestroyed(original));
    VERIFY(!*__current_exception() && !*__current_exception_context());
}
extern "C" void entry() {
    type_info anchor;
    keep = &anchor;
    one(false);
    say("VCRT_FH3_NESTED: rethrow ok\n");
    one(true);
    say("VCRT_FH3_NESTED: PASS ALL\n");
    ExitProcess(0);
}
