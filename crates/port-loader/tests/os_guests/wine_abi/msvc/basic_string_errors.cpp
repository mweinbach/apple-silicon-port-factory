// Freestanding x64 MSVC ABI test. Build with build_basic_string_errors.sh.
// Verify compiler-generated typed FH3 catches, C++ cleanup, and COW/SSO
// backing-store ownership after each failed operation.
using Dword = unsigned long;
using Size = unsigned long long;
extern "C" {
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) void *GetStdHandle(Dword);
__declspec(dllimport) int WriteFile(void *, const void *, Dword, Dword *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(Dword);
__declspec(dllimport) void *GetProcessHeap();
__declspec(dllimport) int HeapValidate(void *, Dword, const void *);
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
static const void *volatile anchor;
extern "C" void anchor_info() {
    type_info t;
    anchor = &t;
}
#else
template <unsigned N> static void say(const char (&text)[N]) {
    Dword written;
    WriteFile(GetStdHandle(Dword(-11)), text, N - 1, &written, nullptr);
}
__declspec(noinline) __declspec(noreturn) static void fail(unsigned line) {
    char text[] = "FAIL basic_string_errors 000\n";
    constexpr unsigned i = sizeof(text) - 5;
    text[i] = char('0' + line / 100 % 10);
    text[i + 1] = char('0' + line / 10 % 10);
    text[i + 2] = char('0' + line % 10);
    say(text);
    ExitProcess(line);
}
#define CHECK(x)            \
    do {                    \
        if (!(x))           \
            fail(__LINE__); \
    } while (0)
#define BUF "?$basic_stringbuf@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@"
#define STR "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@"
template <class T> static T load(void *dll, const char *name) {
    void *p = GetProcAddress(dll, name);
    CHECK(p);
    return reinterpret_cast<T>(p);
}
namespace std {
class exception {
  public:
    const char *message;
    int own;
    virtual ~exception() noexcept = default;
    virtual const char *what() const noexcept = 0;
    static void operator delete(void *) noexcept {
        fail(__LINE__);
    }
};
class logic_error : public exception {};
class bad_alloc : public exception {};
class length_error : public logic_error {};
class out_of_range : public logic_error {};
} // namespace std
static bool equal(const char *a, const char *b) {
    if (!a || !b)
        return false;
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}
static bool alive(const void *p) {
    return HeapValidate(GetProcessHeap(), 0, p) != 0;
}
static volatile unsigned cleanups, catches;
static const void *volatile object;
static const void *volatile backing;
struct Scope {
    ~Scope() noexcept {
        ++cleanups;
    }
};
static void inspect(const std::exception &e, bool vc6, bool bounds) {
    const char *msg = e.what();
    CHECK(equal(msg, bounds ? "invalid string position" : "string too long"));
    object = &e;
    CHECK(alive(object));
    backing = vc6 ? msg - 1 : bounds ? msg : nullptr;
    if (backing)
        CHECK(alive(backing));
    ++catches;
    CHECK(cleanups == catches);
}
static void inspect_alloc(const std::bad_alloc &e) {
    CHECK(equal(e.what(), "bad allocation"));
    object = &e;
    backing = e.own ? e.message : nullptr;
    CHECK(alive(object) && (!backing || alive(backing)));
    ++catches;
    CHECK(cleanups == catches);
}
static void released() {
    CHECK(object && !alive(object));
    CHECK(!backing || !alive(backing));
    object = nullptr;
    backing = nullptr;
}

__declspec(noinline) static void run(const char *lib, bool vc6) {
    auto dll = LoadLibraryA(lib);
    CHECK(dll);
    auto ctor =
        load<void *(*)(void *, const char *, const void *)>(dll, "??0" STR "QEAA@PEBDAEBV?$allocator@D@1@@Z");
    auto dtor = load<void (*)(void *)>(dll, "??1" STR "QEAA@XZ");
    auto str = load<const char *(*)(const void *)>(dll, "?c_str@" STR "QEBAPEBDXZ");
    auto at = load<char *(*)(void *, Size)>(dll, "?at@" STR "QEAAAEAD_K@Z");
    auto erase = load<void *(*)(void *, Size, Size)>(dll, "?erase@" STR "QEAAAEAV12@_K0@Z");
    auto append = load<void *(*)(void *, Size, char)>(dll, "?append@" STR "QEAAAEAV12@_KD@Z");
    auto reserve = load<void (*)(void *, Size)>(dll, "?reserve@" STR "QEAAX_K@Z");
    const char original[] = "the original remains live";
    unsigned char storage[42], alloc = 0;
    storage[0] = storage[41] = 0x91;
    void *s = storage + 1;
    CHECK(ctor(s, original, &alloc) == s);
    const char *ptr = str(s);
    const char *allocated = ptr - (vc6 ? 1 : 0);
    CHECK(alive(allocated));
    CHECK(equal(ptr, original));
    CHECK(at(s, 1) == ptr + 1);

    try {
        Scope scope;
        at(s, sizeof(original) - 1);
        fail(__LINE__);
    } catch (const std::out_of_range &e) {
        inspect(e, vc6, true);
    }
    released();
    try {
        Scope scope;
        erase(s, Size(-1), 0);
        fail(__LINE__);
    } catch (const std::out_of_range &e) {
        inspect(e, vc6, true);
    }
    released();
    try {
        Scope scope;
        append(s, Size(-1), 'X');
        fail(__LINE__);
    } catch (const std::length_error &e) {
        inspect(e, vc6, false);
    }
    released();
    try {
        Scope scope;
        reserve(s, Size(-1));
        fail(__LINE__);
    } catch (const std::length_error &e) {
        inspect(e, vc6, false);
    }
    released();

    auto buf_ctor = load<void *(*)(void *, int)>(dll, "??0" BUF "QEAA@H@Z");
    auto buf_init = load<void (*)(void *, const char *, Size, int)>(dll, "?_Init@" BUF "IEAAXPEBD_KH@Z");
    auto buf_dtor = load<void (*)(void *)>(dll, "??1" BUF "UEAA@XZ");
    const Size extent = vc6 ? 136 : 128;
    unsigned char buffer[138];
    buffer[0] = buffer[extent + 1] = 0x77;
    CHECK(buf_ctor(buffer + 1, 3) == buffer + 1);
    try {
        Scope scope;
        buf_init(buffer + 1, original, Size(-1), 0);
        fail(__LINE__);
    } catch (const std::bad_alloc &e) {
        inspect_alloc(e);
    }
    released();
    buf_init(buffer + 1, original, sizeof(original) - 1, 0);
    buf_dtor(buffer + 1);
    CHECK(buffer[0] == 0x77 && buffer[extent + 1] == 0x77);

    if (!vc6) {
        auto allocate = load<void *(*)(void *, Size)>(dll, "?allocate@?$allocator@G@std@@QEAAPEAG_K@Z");
        auto deallocate =
            load<void (*)(void *, void *, Size)>(dll, "?deallocate@?$allocator@G@std@@QEAAXPEAG_K@Z");
        try {
            Scope scope;
            allocate(&alloc, 0x80000000ULL);
            fail(__LINE__);
        } catch (const std::bad_alloc &e) {
            inspect_alloc(e);
        }
        released();
        auto block = allocate(&alloc, 4);
        CHECK(alive(block));
        deallocate(&alloc, block, 4);
        CHECK(!alive(block));
    }
    CHECK(str(s) == ptr && equal(ptr, original));
    CHECK(erase(s, 3, Size(-1)) == s);
    CHECK(append(s, 2, '!') == s);
    CHECK(str(s) == ptr && equal(ptr, "the!!"));
    CHECK(alive(allocated));
    dtor(s);
    CHECK(!alive(allocated));
    CHECK(storage[0] == 0x91 && storage[41] == 0x91);
}

extern "C" void entry() {
    run("msvcp60.dll", true);
    run("msvcp80.dll", false);
    run("msvcp90.dll", false);
    CHECK(catches == 17 && cleanups == 17);
    say("PASS basic_string_errors\n");
    ExitProcess(0);
}
#endif
