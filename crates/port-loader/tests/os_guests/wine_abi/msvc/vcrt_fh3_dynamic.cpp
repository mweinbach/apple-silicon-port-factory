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
    char text[] = "UCRT_FH3: FAIL line 000\n";
    text[20] = '0' + (line / 100) % 10;
    text[21] = '0' + (line / 10) % 10;
    text[22] = '0' + line % 10;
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
static __declspec(noinline) void source() {
    Guard inner{1};
    throw Leaf();
}
static __declspec(noinline) void inside(bool retry) {
    try {
        Guard middle{2};
        source();
        fail(__LINE__);
    } catch (const Wrong &) {
        fail(__LINE__);
    } catch (const Root &e) {
        VERIFY(stage == 2 && live == 1 && e.value == 42);
        VERIFY(!__uncaught_exception() && *__current_exception_context());
        Record *r = *__current_exception();
        VERIFY(r && r->code == 0xe06d7363 && r->count == 4 && r->info[2]);
        original = (const void *)r->info[1];
        VERIFY(original == &e && !_IsExceptionObjectToBeDestroyed(&e));
        stage = 3;
        if (retry)
            throw;
    }
}
static __declspec(noinline) void retry() {
    try {
        Guard outer{4};
        inside(true);
        fail(__LINE__);
    } catch (const Leaf &e) {
        VERIFY(stage == 4 && live == 1 && original == &e);
        VERIFY(!__uncaught_exception() && *__current_exception_context());
        VERIFY(e.value == 42 && e.marker == 93 && !_IsExceptionObjectToBeDestroyed(&e));
        Record *r = *__current_exception();
        VERIFY(r && r->info[1] == (Address)&e);
        stage = 5;
    }
}
static __declspec(noinline) void by_value() {
    try {
        source();
        fail(__LINE__);
    } catch (Leaf e) {
        VERIFY(stage == 1 && live == 2 && copied == 1);
        VERIFY(!__uncaught_exception() && *__current_exception_context());
        VERIFY(e.value == 42 && e.marker == 93);
        Record *r = *__current_exception();
        VERIFY(r && r->info[1] != (Address)&e);
        stage = 2;
    }
}
static void check_idle(int wanted) {
    VERIFY(!live && stage == wanted && !__uncaught_exception());
    VERIFY(!*__current_exception() && !*__current_exception_context());
    VERIFY(!original || _IsExceptionObjectToBeDestroyed(original));
    stage = copied = 0;
}

// Use the exact same compiler-emitted x64 C++ metadata for every DLL entry.
// The only assembler is a tail jump as emitted by an ordinary import library.
extern "C" {
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
void *volatile selected_throw, *volatile selected_handler;
}
__asm__(".text\n.p2align 4\n.globl _CxxThrowException\n_CxxThrowException:\n"
        " jmpq *selected_throw(%rip)\n"
        ".p2align 4\n.globl __CxxFrameHandler3\n__CxxFrameHandler3:\n"
        " jmpq *selected_handler(%rip)\n");

static void print(const char *s) {
    DWORD len = 0, n = 0;
    while (s[len])
        ++len;
    VERIFY(WriteFile(GetStdHandle((DWORD)-11), s, len, &n, nullptr) && n == len);
}
static __declspec(noinline) void run(const char *dll, const char *name) {
    print(dll);
    say("!");
    print(name);
    say("\n");
    void *h = LoadLibraryA(dll);
    VERIFY(h);
    selected_handler = GetProcAddress(h, name);
    selected_throw = GetProcAddress(h, "_CxxThrowException");
    VERIFY(selected_handler && selected_throw);
    original = nullptr;
    check_idle(0);
    inside(false);
    check_idle(3);
    by_value();
    check_idle(2);
    retry();
    check_idle(5);
}

extern "C" void entry() {
    type_info anchor;
    keep = &anchor;
    static const char *dlls[] = {
        "vcruntime140.dll", "ucrtbase.dll", "msvcr120.dll",
#ifdef INCLUDE_LEGACY
        "msvcr80.dll",      "msvcr90.dll",  "msvcr100.dll", "msvcr110.dll", "msvcrt.dll",
#endif
    };
    for (const char *dll : dlls) {
        run(dll, "__CxxFrameHandler3");
#ifdef INCLUDE_ALIASES
        run(dll, "__CxxFrameHandler2");
        run(dll, "__CxxFrameHandler");
#endif
    }
#ifdef INCLUDE_LEGACY
    say("VCRT_FH3_LEGACY: PASS ALL\n");
#elif defined(INCLUDE_ALIASES)
    say("VCRT_FH3_ALIASES: PASS ALL\n");
#else
    say("VCRT_FH3_DYNAMIC: PASS ALL\n");
#endif
    ExitProcess(0);
}
