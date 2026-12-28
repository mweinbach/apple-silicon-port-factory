// clang targeting x64 MSVC emits typed catch clauses with native FH3
// records, while a second object anchors the type_info vtable.
using Dword = unsigned long;
using Word = unsigned long long;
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
template <unsigned N> void say(const char (&s)[N]) {
    Dword n = 0;
    WriteFile(GetStdHandle(Dword(-11)), s, N - 1, &n, nullptr);
}
__declspec(noinline) __declspec(noreturn) void fail(unsigned line) {
    char text[] = "FAIL msvcp_errors 000\n";
    text[18] = char('0' + (line / 100) % 10);
    text[19] = char('0' + (line / 10) % 10);
    text[20] = char('0' + line % 10);
    say(text);
    ExitProcess(line);
}
#define CHECK(x)            \
    do {                    \
        if (!(x))           \
            fail(__LINE__); \
    } while (0)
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
static const void *volatile last_object;
static const void *volatile last_message;
static volatile unsigned caught;
namespace std {
class exception {
  public:
    const char *message;
    unsigned char ownership;
    virtual ~exception() noexcept = default;
    virtual const char *what() const noexcept = 0;
    static void operator delete(void *) noexcept {
        fail(__LINE__);
    }
};
class logic_error : public exception {};
class runtime_error : public exception {};
class overflow_error : public runtime_error {};
class invalid_argument : public logic_error {};
class out_of_range : public logic_error {};
class length_error : public logic_error {};
class regex_error : public runtime_error {
  public:
    int regex_code;
};
class bad_alloc : public exception {};
class bad_function_call : public exception {};
struct error_code {
    int value;
    const void *category;
};
class future_error : public logic_error {
  public:
    error_code code;
};
class system_error : public runtime_error {
  public:
    error_code code;
};
} // namespace std
static_assert(sizeof(std::system_error) == 40 && sizeof(std::exception) == 24 &&
              sizeof(std::regex_error) == 32);
static void inspect(const std::exception &e, const char *msg) {
    last_object = &e;
    CHECK(alive(&e));
    CHECK(equal(e.what(), msg));
    last_message = e.ownership ? e.message : nullptr;
    CHECK(!last_message || alive(last_message));
    ++caught;
}
static void released() {
    CHECK(last_object && !alive(last_object));
    CHECK(!last_message || !alive(last_message));
    last_object = nullptr;
    last_message = nullptr;
}
template <class F> F load(void *dll, const char *name) {
    void *p = GetProcAddress(dll, name);
    CHECK(p);
    return reinterpret_cast<F>(p);
}
using StringThrow = void (*)(const char *);
using IntThrow = void (*)(int);
using FutureThrow = void (*)(const std::error_code *);
using NoArg = void (*)();
struct ExceptionPtr {
    void *record, *control;
};
using Rethrow = void (*)(const ExceptionPtr *);
template <class E> __declspec(noinline) static void string_failure(void *dll, const char *name) {
    auto raise = load<StringThrow>(dll, name);
    char text[] = "diagnostic payload beyond SSO";
    try {
        raise(text);
        fail(__LINE__);
    } catch (const E &e) {
        CHECK(e.message != text);
        inspect(e, text);
    }
    released();
}
template <class E>
__declspec(noinline) static void basic_failure(void *dll, const char *name, const char *message) {
    auto raise = load<NoArg>(dll, name);
    try {
        raise();
        fail(__LINE__);
    } catch (const E &e) {
        inspect(e, message);
    }
    released();
}
__declspec(noinline) static void probe(const char *dll_name, unsigned version) {
    void *dll = LoadLibraryA(dll_name);
    CHECK(dll);
    string_failure<std::runtime_error>(dll, "?_Xruntime_error@std@@YAXPEBD@Z");
    string_failure<std::invalid_argument>(dll, "?_Xinvalid_argument@std@@YAXPEBD@Z");
    string_failure<std::length_error>(dll, "?_Xlength_error@std@@YAXPEBD@Z");
    string_failure<std::out_of_range>(dll, "?_Xout_of_range@std@@YAXPEBD@Z");
    if (version < 110)
        return;
    basic_failure<std::bad_alloc>(dll, "?_Xbad_alloc@std@@YAXXZ", "bad allocation");
    basic_failure<std::bad_function_call>(dll, "?_Xbad_function_call@std@@YAXXZ", "bad function call");
    auto regex = load<IntThrow>(dll, "?_Xregex_error@std@@YAXW4error_type@regex_constants@1@@Z");
    try {
        regex(2);
        fail(__LINE__);
    } catch (const std::regex_error &e) {
        CHECK(e.regex_code == 2);
        inspect(e, "regex_error(error_escape)");
    }
    released();
    const int category = 6;
    auto raise = load<FutureThrow>(dll, "?_Throw_future_error@std@@YAXAEBVerror_code@1@@Z");
    const std::error_code ec = {version == 110 ? 2 : 3, &category};
    try {
        raise(&ec);
        fail(__LINE__);
    } catch (const std::future_error &e) {
        CHECK(e.code.value == ec.value && e.code.category == ec.category);
        inspect(e, "promise already satisfied");
    }
    released();
    auto raise_c = load<IntThrow>(dll, "?_Throw_C_error@std@@YAXH@Z");
    if (version < 140)
        raise_c(0);
    try {
        raise_c(4);
        fail(__LINE__);
    } catch (const std::system_error &e) {
        CHECK(e.code.value == 22 && e.code.category);
        const auto *table = *reinterpret_cast<void *const *const *>(e.code.category);
        using Name = const char *(*)(const void *);
        CHECK(equal(reinterpret_cast<Name>(table[1])(e.code.category), "generic"));
        // VC11 and VC12 both map C result 4 through _Throw_Cpp_error(1).
        // Starting with VC12, _System_error appends the category message.
        inspect(e, version == 110 ? "invalid argument" : "invalid argument: invalid argument");
    }
    released();
    ExceptionPtr empty{};
    auto rethrow = load<Rethrow>(dll, "?_Rethrow_future_exception@std@@YAXVexception_ptr@1@@Z");
    try {
        rethrow(&empty);
        fail(__LINE__);
    } catch (const std::exception &e) {
        inspect(e, "bad exception");
    }
    released();
}
__declspec(noinline) static void early(const char *dll_name, bool vc6) {
    void *dll = LoadLibraryA(dll_name);
    CHECK(dll);
    basic_failure<std::length_error>(dll, vc6 ? "?_Xlen@std@@YAXXZ" : "?_Xlen@_String_base@std@@SAXXZ",
                                     "string too long");
    basic_failure<std::out_of_range>(dll, vc6 ? "?_Xran@std@@YAXXZ" : "?_Xran@_String_base@std@@SAXXZ",
                                     "invalid string position");
#ifdef CHECK_XINVARG
    if (!vc6)
        basic_failure<std::invalid_argument>(dll, "?_Xinvarg@_String_base@std@@SAXXZ",
                                             "invalid string argument");
#endif
}
#ifdef CHECK_CONTEXT
extern "C" __declspec(dllimport) void *HeapAlloc(void *, Dword, Word);
extern "C" __declspec(dllimport) int HeapFree(void *, Dword, void *);
using ContextCall = void (*)(const void *, void *, bool);
static volatile unsigned invoked, cleaned;
static void *volatile expected_this;
static void *volatile expected_function;
static volatile bool expected_external;
template <typename T> static void store(void *p, T value) {
    __builtin_memcpy(p, &value, sizeof(value));
}
template <typename T> static T read(const void *p) {
    T value;
    __builtin_memcpy(&value, p, sizeof(value));
    return value;
}
static void invoke(void *obj) {
    CHECK(obj == expected_this && invoked == 0 && cleaned == 0);
    CHECK(read<void *>(static_cast<char *>(expected_function) + 56) == obj);
    invoked = 1;
}
static void cleanup(void *obj, bool external) {
    CHECK(obj == expected_this && expected_external == external && invoked == 1 && cleaned == 0);
    if (external)
        CHECK(HeapFree(GetProcessHeap(), 0, obj));
    cleaned = 1;
}
__declspec(noinline) static void context(const char *name) {
    void *dll = LoadLibraryA(name);
    CHECK(dll);
    auto call = load<ContextCall>(
        dll, "?_CallInContext@_ContextCallback@details@Concurrency@@QEBAXV?$function@$$A6AXXZ@std@@_N@Z");
    unsigned char padding[66];
    padding[0] = padding[65] = 0x81;
    unsigned char *function = padding + 1;
    unsigned char context_storage[9] = {};
    unsigned char *self = context_storage + 1;
    unsigned char slots[42];
    slots[0] = slots[41] = 0x9a;
    void *table = slots + 1;
    store(slots + 17, &invoke);
    store(slots + 33, &cleanup);
    for (unsigned i = 0; i != 2; ++i) {
        void *obj = i ? HeapAlloc(GetProcessHeap(), 0, 16) : function;
        CHECK(obj);
        store(obj, table);
        store(function + 56, obj);
        expected_function = function;
        expected_this = obj;
        expected_external = i != 0;
        invoked = 0;
        cleaned = 0;
        call(self, function, i == 0);
        CHECK(invoked == 1 && cleaned == 1);
        CHECK(!read<void *>(function + 56));
        CHECK(padding[0] == 0x81 && padding[65] == 0x81 && slots[0] == 0x9a && slots[41] == 0x9a);
        if (i)
            CHECK(!alive(obj));
    }
    try {
        call(self, function, false);
        fail(__LINE__);
    } catch (const std::bad_function_call &e) {
        inspect(e, "bad function call");
    }
    released();
    CHECK(invoked == 1 && cleaned == 1);
    CHECK(!read<void *>(function + 56) && padding[0] == 0x81 && padding[65] == 0x81);
}
#endif
extern "C" void entry() {
    probe("msvcp100.dll", 100);
    CHECK(caught == 4);
    probe("msvcp110.dll", 110);
    CHECK(caught == 14);
    probe("msvcp120.dll", 120);
    CHECK(caught == 24);
    probe("msvcp140.dll", 140);
    CHECK(caught == 34);
    probe("msvcp_win.dll", 140);
    CHECK(caught == 44);
    early("msvcp60.dll", true);
    early("msvcp80.dll", false);
    early("msvcp90.dll", false);
#ifdef CHECK_XINVARG
    CHECK(caught == 52);
#else
    CHECK(caught == 50);
#endif
#ifdef CHECK_NOMEMORY
    unsigned before = caught;
    const char *early_dlls[] = {"msvcp60.dll", "msvcp80.dll", "msvcp90.dll", "msvcp100.dll"};
    for (const char *dll_name : early_dlls) {
        void *dll = LoadLibraryA(dll_name);
        CHECK(dll);
        basic_failure<std::bad_alloc>(dll, "?_Nomemory@std@@YAXXZ", "bad allocation");
        if (dll_name[5] == '9' || dll_name[5] == '1')
            basic_failure<std::bad_alloc>(dll, "?_Xmem@tr1@std@@YAXXZ", "bad allocation");
    }
    CHECK(caught == before + 6);
#endif
#ifdef CHECK_CONTEXT
    const unsigned before_context = caught;
    context("msvcp140.dll");
    context("msvcp_win.dll");
    CHECK(caught == before_context + 2);
#endif
#ifdef CHECK_INBOX_THROW
    const unsigned before_inbox = caught;
    const char *desktop[] = {"msvcp140.dll", "msvcp_win.dll"};
    for (const char *name : desktop) {
        void *dll = LoadLibraryA(name);
        CHECK(dll);
        string_failure<std::overflow_error>(dll, "?_Xoverflow_error@std@@YAXPEBD@Z");
        auto raise_cpp = load<IntThrow>(dll, "?_Throw_Cpp_error@std@@YAXH@Z");
        try {
            raise_cpp(1);
            fail(__LINE__);
        } catch (const std::system_error &e) {
            CHECK(e.code.value == 22 && e.code.category);
            const auto *table = *reinterpret_cast<void *const *const *>(e.code.category);
            using Name = const char *(*)(const void *);
            CHECK(equal(reinterpret_cast<Name>(table[1])(e.code.category), "generic"));
            inspect(e, "invalid argument: invalid argument");
        }
        released();
    }
    CHECK(caught == before_inbox + 4);
#endif
    say("PASS msvcp_errors\n");
    ExitProcess(0);
}
#endif
