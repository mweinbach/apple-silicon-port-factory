// Freestanding clang-cl test. Real MSVC x64 catchable types and cleanup
// scopes verify the operator-new paths across every compatible generation.
using Size = unsigned long long;
using Dword = unsigned long;
extern "C" {
__declspec(dllimport) void *GetStdHandle(Dword);
__declspec(dllimport) int WriteFile(void *, const void *, Dword, Dword *, void *);
__declspec(dllimport) void *LoadLibraryW(const wchar_t *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) int FreeLibrary(void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(Dword);
}
class type_info {
  public:
    virtual ~type_info() noexcept;
    static void operator delete(void *) noexcept {
        ExitProcess(253);
    }
};
#ifdef LEGACY_ANCHOR
type_info::~type_info() noexcept = default;
extern "C" void keep_type_info() {
    type_info ti;
}
#else
template <size_t N> static void say(const char (&text)[N]) {
    Dword count = 0;
    if (!WriteFile(GetStdHandle(Dword(-11)), text, N - 1, &count, nullptr) || count != N - 1)
        ExitProcess(254);
}
__declspec(noreturn) static void fail(int line) {
    char text[] = "FAIL legacy_new line 000\n";
    text[sizeof(text) - 5] = '0' + (line / 100) % 10;
    text[sizeof(text) - 4] = '0' + (line / 10) % 10;
    text[sizeof(text) - 3] = '0' + line % 10;
    say(text);
    ExitProcess(line);
}
#define VERIFY(expr)        \
    do {                    \
        if (!(expr))        \
            fail(__LINE__); \
    } while (0)
namespace std {
class exception {
  public:
    virtual ~exception() noexcept;
    virtual const char *what() const noexcept;
    const char *message;
    int owned;
};
class bad_alloc : public exception {};
} // namespace std
static_assert(sizeof(std::bad_alloc) == 24);
using Handler = int (*)(Size);
using Set = Handler (*)(Handler);
using Query = Handler (*)();
using Mode = int (*)(int);
using Allocate = void *(*)(Size);
using DebugAllocate = void *(*)(Size, int, const char *, int);
using Delete = void (*)(void *);
using DebugDelete = void (*)(void *, int, const char *, int);
static volatile unsigned calls, unwinding;
static int retry(Size amount) {
    VERIFY(amount == Size(-1));
    return ++calls == 1;
}
struct Scope {
    ~Scope() {
        ++unwinding;
    }
};
static bool same(const char *left, const char *right) {
    if (!left || !right)
        return false;
    while (*left && *left == *right) {
        ++left;
        ++right;
    }
    return *left == *right;
}
template <class F> static F resolve(void *lib, const char *name) {
    void *f = GetProcAddress(lib, name);
    VERIFY(f);
    return reinterpret_cast<F>(f);
}
static void check(const wchar_t *dll, bool old, bool placement) {
    void *lib = LoadLibraryW(dll);
    VERIFY(lib);
    Set handler = resolve<Set>(lib, "?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z");
    Query query = resolve<Query>(lib, "?_query_new_handler@@YAP6AH_K@ZXZ");
    Mode mode = resolve<Mode>(lib, "?_set_new_mode@@YAHH@Z");
    Handler previous = handler(retry);
    VERIFY(query() == retry);
    int oldmode = mode(0);
    for (unsigned i = 0; i < 2; i++) {
        Allocate alloc = resolve<Allocate>(lib, i ? "??_U@YAPEAX_K@Z" : "??2@YAPEAX_K@Z");
        DebugAllocate dbg = resolve<DebugAllocate>(lib, i ? "??_U@YAPEAX_KHPEBDH@Z" : "??2@YAPEAX_KHPEBDH@Z");
        Delete release = resolve<Delete>(lib, i ? "??_V@YAXPEAX@Z" : "??3@YAXPEAX@Z");
        void *memory = alloc(0);
        VERIFY(memory);
        release(memory);
        memory = dbg(31, 1, "fixture.cpp", 71);
        VERIFY(memory);
        static_cast<volatile unsigned char *>(memory)[30] = 0x5a;
        if (placement) {
            DebugDelete del = resolve<DebugDelete>(lib, i ? "??_V@YAXPEAXHPEBDH@Z" : "??3@YAXPEAXHPEBDH@Z");
            del(memory, 1, "fixture.cpp", 71);
            del(nullptr, 1, "fixture.cpp", 71);
        } else {
            release(memory);
        }
        calls = 0;
        unwinding = 0;
        bool caught = false;
        try {
            Scope scope;
            void *failed = i ? dbg(Size(-1), 1, nullptr, 17) : alloc(Size(-1));
            VERIFY(old && !failed);
        } catch (const std::bad_alloc &failure) {
            VERIFY(!old && unwinding == 1);
            VERIFY(same(failure.what(), "bad allocation"));
            VERIFY(failure.owned == 0 || failure.owned == 1);
            caught = true;
        } catch (...) {
            fail(__LINE__);
        }
        VERIFY(caught != old && calls == 2 && unwinding == 1);
    }
    VERIFY(handler(previous) == retry);
    VERIFY(mode(oldmode) == 0);
    VERIFY(FreeLibrary(lib));
}
extern "C" void entry() {
    check(L"msvcrt.dll", true, false);
    check(L"msvcr80.dll", false, false);
    check(L"msvcr90.dll", false, false);
    check(L"msvcr100.dll", false, false);
    check(L"msvcr110.dll", false, false);
    check(L"msvcr120.dll", false, true);
    say("PASS legacy_new\n");
    ExitProcess(0);
}
#endif
