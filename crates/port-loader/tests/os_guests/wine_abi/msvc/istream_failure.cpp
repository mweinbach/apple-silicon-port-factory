// Freestanding x64 MSVC ABI test. Build with build_istream_failure.sh.
// Verify compiler-generated typed FH3 catches, C++ cleanup, and nested
// input sentry state, release order and exception object lifetime.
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
    char text[] = "FAIL istream_failure 000\n";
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
class runtime_error : public exception {};
class _System_error : public runtime_error {
  public:
    int value;
    const void *category;
};
class system_error : public _System_error {};
class ios_base {
  public:
    class failure : public system_error {};
};
} // namespace std
static_assert(sizeof(std::ios_base::failure) == 40);
#define BUF "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define IST "?$basic_istream@DU?$char_traits@D@std@@@std@@"
using Count = long long;
using Byte = unsigned char;
static int (*rdstate)(void *);
static void *ios;
static volatile int depth, events, cleanups, observed;
static volatile Count report;
static const void *volatile object;
static const void *volatile message;
static bool alive(const void *p) {
    return HeapValidate(GetProcessHeap(), 0, p) != 0;
}
static bool equal(const char *s, const char *t) {
    if (!s || !t)
        return false;
    while (*s && *s == *t) {
        ++s;
        ++t;
    }
    return *s == *t;
}
struct Scope {
    ~Scope() noexcept {
        ++cleanups;
    }
};
static void lock(void *) {
    ++depth;
    events = events * 10 + 1;
}
static Count available(void *) {
    CHECK(depth == 1);
    events = events * 10 + 2;
    return report;
}
static Count partial(void *, Byte *dst, Count n) {
    CHECK(depth == 2 && n == 2 && dst);
    events = events * 10 + 3;
    dst[0] = 0xf2;
    return 1;
}
static void unlock(void *) {
    CHECK(depth > 0);
    observed = observed * 10 + rdstate(ios);
    --depth;
    events = events * 10 + 4;
}
__declspec(noinline) static void probe(const char *lib) {
    auto dll = LoadLibraryA(lib);
    CHECK(dll);
    auto make_buffer = load<void *(*)(void *)>(dll, "??0" BUF "IEAA@XZ");
    auto drop_buffer = load<void (*)(void *)>(dll, "??1" BUF "UEAA@XZ");
    auto make_stream = load<void *(*)(void *, void *, Byte, Byte, int)>(
        dll, "??0" IST "QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N1@Z");
    auto drop_stream = load<void (*)(void *)>(dll, "??_D" IST "QEAAXXZ");
    auto count = load<Count (*)(void *)>(dll, "?gcount@" IST "QEBA_JXZ");
    auto readsome = load<Count (*)(void *, Byte *, Count)>(dll, "?readsome@" IST "QEAA_JPEAD_J@Z");
    auto except = load<void (*)(void *, int)>(dll, "?exceptions@ios_base@std@@QEAAXH@Z");
    auto clear = load<void (*)(void *, int)>(dll, "?clear@ios_base@std@@QEAAXH@Z");
    rdstate = load<int (*)(void *)>(dll, "?rdstate@ios_base@std@@QEBAHXZ");
    alignas(8) Byte a[106], b[122], dst[4] = {5, 6, 7, 8};
    for (auto &i : a)
        i = 0;
    for (auto &i : b)
        i = 0;
    Byte *buf = a + 1, *stream = b + 1;
    ios = stream + 24;
    CHECK(make_buffer(buf) == buf);
    CHECK(make_stream(stream, buf, 0, 0, 1) == stream);
    void *table[15], **original, **active = table;
    __builtin_memcpy(&original, buf, 8);
    for (int i = 0; i < 15; ++i)
        table[i] = original[i];
    table[1] = (void *)lock;
    table[2] = (void *)unlock;
    table[5] = (void *)available;
    table[8] = (void *)partial;
    __builtin_memcpy(buf, &active, 8);
    report = 3;
    cleanups = events = observed = depth = 0;
    except(ios, 2);
    try {
        Scope scope;
        readsome(stream, dst + 1, 2);
        fail(__LINE__);
    } catch (const std::ios_base::failure &e) {
        CHECK(depth == 0 && events == 121344 && cleanups == 1);
        CHECK(observed == 33);
        CHECK(rdstate(ios) == 3 && count(stream) == 1);
        CHECK(equal(e.what(), "failbit is set") && e.value == 1 && e.category);
        CHECK(dst[0] == 5 && dst[1] == 0xf2 && dst[2] == 7 && dst[3] == 8);
        object = &e;
        message = e.what();
        CHECK(e.own && alive(object) && alive(message));
    } catch (...) {
        fail(__LINE__);
    }
    CHECK(!alive(object) && !alive(message));
    except(ios, 0);
    clear(ios, 0);
    events = observed = 0;
    report = -2;
    CHECK(readsome(stream, dst + 1, 2) == 0 && count(stream) == 0);
    CHECK(events == 124 && !depth && observed == 1 && rdstate(ios) == 1);
    clear(ios, 0);
    events = observed = 0;
    report = 0;
    CHECK(readsome(stream, dst + 1, 2) == 0);
    CHECK(events == 124 && !depth && !observed && !rdstate(ios));
    __builtin_memcpy(buf, &original, 8);
    drop_stream(stream);
    drop_buffer(buf);
    CHECK(!a[0] && !a[105] && !b[0] && !b[121]);
}
extern "C" void entry() {
    probe("msvcp140.dll");
    probe("msvcp_win.dll");
    say("PASS istream_failure\n");
    ExitProcess(0);
}
#endif
