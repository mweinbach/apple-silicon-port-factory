// Compile twice with build_pre80.sh to supply a real type_info vtable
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
    char text[] = "VCRT_FH3_PRE80: FAIL line 000\n";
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
class exception {
    struct Message {
        const char *what;
        int owned;
    } message;

  public:
    exception() noexcept : message{"guest instance", false} {}
    exception(const exception &source) noexcept : message{nullptr, 0} {
        __std_exception_copy(&source.message, &message);
    }
    virtual ~exception() noexcept {
        if (message.owned) {
            VERIFY(message.owned == 1 && owned(message.what) && message.what == copied_msg);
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

class bad_cast : public exception {};
class bad_typeid : public exception {};
class __non_rtti_object : public bad_typeid {};
class Concrete : public exception {};
namespace std {
class bad_cast : public ::exception {};
class bad_typeid : public ::exception {};
class __non_rtti_object : public ::exception {};
} // namespace std
static_assert(sizeof(exception) == 24 && sizeof(__non_rtti_object) == 24);
extern "C" void *raw_typeid(const void *) __asm__("__RTtypeid");
extern "C" void *raw_cast(const void *, int, const void *, const void *, int) __asm__("__RTDynamicCast");
extern "C" void *raw_complete(const void *) __asm__("__RTCastToVoid");
struct Guard {
    ~Guard() noexcept {
        VERIFY(__uncaught_exception());
        ++guards;
    }
};
static void check_catch(const exception &e, const char *raw, const char *what, bool value) {
    VERIFY(!__uncaught_exception() && *__current_exception_context());
    Record *r = *__current_exception();
    VERIFY(r && r->code == 0xe06d7363 && r->count == 4 && r->info[2]);
    auto root = (const exception *)r->info[1];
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
static __declspec(noinline) void valid(const exception *e) {
    VERIFY(e && eq((const char *)&typeid(*e) + 16, ".?AVConcrete@@"));
    VERIFY(dynamic_cast<const Concrete *>(e) == e && dynamic_cast<const bad_cast *>(e) == nullptr);
    VERIFY(dynamic_cast<const void *>(e) == e && raw_complete(nullptr) == nullptr);
    VERIFY(!raw_cast(nullptr, 0, &typeid(exception), &typeid(bad_cast), 1));
}
static __declspec(noinline) void failed_cast(const exception &e) {
    try {
        Guard first;
        const auto &derived = dynamic_cast<const bad_typeid &>(e);
        typed = &typeid(derived);
        fail(__LINE__);
    } catch (const std::bad_cast &) {
        fail(__LINE__);
    } catch (const bad_cast &err) {
        check_catch(err, ".?AVbad_cast@@", "Bad dynamic_cast!", false);
        throw;
    }
}
static __declspec(noinline) void retry(const exception &e) {
    try {
        Guard second;
        failed_cast(e);
        fail(__LINE__);
    } catch (const exception &base) {
        check_catch(base, ".?AVbad_cast@@", "Bad dynamic_cast!", false);
        VERIFY(dynamic_cast<const bad_cast *>(&base) == &base);
        VERIFY(dynamic_cast<const std::bad_cast *>(&base) == nullptr);
    }
}
static __declspec(noinline) void null_type(const exception *e) {
    try {
        Guard first;
        typed = &typeid(*e);
        fail(__LINE__);
    } catch (const std::bad_typeid &) {
        fail(__LINE__);
    } catch (bad_typeid err) {
        check_catch(err, ".?AVbad_typeid@@", "Attempted a typeid of NULL pointer!", true);
    }
}
static __declspec(noinline) void invalid(int mode) {
    void *corrupt = nullptr;
    try {
        Guard first;
        if (mode == 0)
            raw_typeid(&corrupt);
        else if (mode == 1)
            raw_cast(&corrupt, 0, &typeid(exception), &typeid(Concrete), 0);
        else
            raw_complete(&corrupt);
        fail(__LINE__);
    } catch (const std::__non_rtti_object &) {
        fail(__LINE__);
    } catch (const bad_typeid &e) {
        check_catch(e, ".?AV__non_rtti_object@@",
                    mode == 0 ? "Bad read pointer - no RTTI data!" : "Access violation - no RTTI data!",
                    false);
        VERIFY(dynamic_cast<const __non_rtti_object *>(&e) == &e);
    }
}
static const exception *volatile null_ptr;
extern "C" void anchor_info();
extern "C" void entry() {
    anchor_info();
    Concrete obj;
    valid(&obj);
    say("VCRT_FH3_PRE80: valid casts\n");
    retry(obj);
    check_idle(2, 0);
    say("VCRT_FH3_PRE80: global bad_cast and rethrow\n");
    null_type(null_ptr);
    check_idle(1, 1);
    say("VCRT_FH3_PRE80: global bad_typeid by value\n");
    for (int mode = 0; mode < 3; ++mode) {
        invalid(mode);
        check_idle(1, 0);
    }
    say("VCRT_FH3_PRE80: PASS ALL\n");
    ExitProcess(0);
}
#endif
