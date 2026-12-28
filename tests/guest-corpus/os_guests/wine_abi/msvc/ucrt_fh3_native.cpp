// Compile twice with build_fh3_native.sh to supply a real type_info vtable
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
    char text[] = "UCRT_FH3_NATIVE: FAIL line 000\n";
    text[27] = '0' + (line / 100) % 10;
    text[28] = '0' + (line / 10) % 10;
    text[29] = '0' + line % 10;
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
static const type_info *volatile typed;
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
static void check_catch(const std::exception &e, const char *raw, const char *what, bool value) {
    VERIFY(!__uncaught_exception() && *__current_exception_context());
    Record *r = *__current_exception();
    VERIFY(r && r->code == 0xe06d7363 && r->count == 4 && r->info[2]);
    auto root = (const std::exception *)r->info[1];
    VERIFY(owned(root) && !_IsExceptionObjectToBeDestroyed(root));
    VERIFY(owned(root->what()) && eq(root->what(), what));
    VERIFY(eq((const char *)&typeid(e) + 16, raw));
    VERIFY(owned(e.what()) && eq(e.what(), what));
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
static __declspec(noinline) void value() {
    try {
        Guard first;
        std::_Xbad_alloc();
        fail(__LINE__);
    } catch (const std::logic_error &) {
        fail(__LINE__);
    } catch (std::bad_alloc e) {
        check_catch(e, ".?AVbad_alloc@std@@", "bad allocation", true);
    }
}
static __declspec(noinline) void slice() {
    try {
        Guard first;
        std::_Xout_of_range("bounds");
        fail(__LINE__);
    } catch (std::logic_error e) {
        check_catch(e, ".?AVlogic_error@std@@", "bounds", true);
    }
}
static __declspec(noinline) void inner() {
    try {
        Guard first;
        std::_Xout_of_range("outside");
        fail(__LINE__);
    } catch (const std::exception &e) {
        check_catch(e, ".?AVout_of_range@std@@", "outside", false);
        VERIFY(dynamic_cast<const std::logic_error *>(&e) == &e);
        VERIFY(dynamic_cast<const std::bad_alloc *>(&e) == nullptr);
        throw;
    }
}
static __declspec(noinline) void rethrow() {
    try {
        Guard second;
        inner();
        fail(__LINE__);
    } catch (const std::out_of_range &e) {
        check_catch(e, ".?AVout_of_range@std@@", "outside", false);
        VERIFY(guards == 2);
    }
}
static __declspec(noinline) void failed_cast(const std::exception &e) {
    try {
        Guard first;
        const auto &derived = dynamic_cast<const std::bad_alloc &>(e);
        typed = &typeid(derived);
        fail(__LINE__);
    } catch (const std::bad_cast &err) {
        check_catch(err, ".?AVbad_cast@std@@", "Bad dynamic_cast!", false);
    }
}
static __declspec(noinline) void null_typeid(const std::exception *e) {
    try {
        Guard first;
        typed = &typeid(*e);
        fail(__LINE__);
    } catch (const std::bad_typeid &err) {
        check_catch(err, ".?AVbad_typeid@std@@", "Attempted a typeid of NULL pointer!", false);
    }
}
static const std::exception *volatile null_ptr;
extern "C" void anchor_info();
extern "C" void entry() {
    anchor_info();
    value();
    check_idle(1, 1);
    say("UCRT_FH3_NATIVE: native bad_alloc by value\n");
    slice();
    check_idle(1, 1);
    say("UCRT_FH3_NATIVE: native logic_error slicing\n");
    rethrow();
    check_idle(2, 0);
    say("UCRT_FH3_NATIVE: native rethrow by reference\n");
    std::exception e;
    failed_cast(e);
    check_idle(1, 0);
    say("UCRT_FH3_NATIVE: bad_cast by reference\n");
    null_typeid(null_ptr);
    check_idle(1, 0);
    say("UCRT_FH3_NATIVE: bad_typeid by reference\n");
    say("UCRT_FH3_NATIVE: PASS ALL\n");
    ExitProcess(0);
}
#endif
