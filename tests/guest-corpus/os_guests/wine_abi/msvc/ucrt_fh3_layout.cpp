// Compile twice with build_fh3_layout.sh to supply a real type_info vtable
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
    char text[] = "UCRT_FH3_LAYOUT: FAIL line 000\n";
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
static volatile int live, copied, cleaned;
struct Guard {
    ~Guard() noexcept {
        VERIFY(__uncaught_exception());
        ++cleaned;
    }
};
struct Left {
    int a;
    Left() noexcept : a(21) {
        ++live;
    }
    Left(const Left &r) noexcept : a(r.a) {
        ++live;
        ++copied;
    }
    ~Left() noexcept {
        --live;
    }
    virtual int first() const noexcept {
        return a;
    }
};
struct Right {
    int b;
    Right() noexcept : b(37) {
        ++live;
    }
    Right(const Right &r) noexcept : b(r.b) {
        ++live;
        ++copied;
    }
    ~Right() noexcept {
        --live;
    }
    virtual int second() const noexcept {
        return b;
    }
};
struct Pair : Left, Right {
    int tag;
    Pair() noexcept : tag(101) {}
    int first() const noexcept override {
        return tag + a;
    }
    int second() const noexcept override {
        return tag + b;
    }
};
struct Root {
    int base;
    Root() noexcept : base(9) {
        ++live;
    }
    Root(const Root &r) noexcept : base(r.base) {
        ++live;
        ++copied;
    }
    ~Root() noexcept {
        --live;
    }
    virtual int value() const noexcept {
        return base;
    }
};
struct Carrier : virtual Root {
    int first;
    Carrier() noexcept : first(17) {}
    Carrier(const Carrier &r) noexcept : Root(r), first(r.first) {
        ++copied;
    }
};
struct Side : virtual Root {
    int second;
    Side() noexcept : second(33) {}
};
struct Diamond : Carrier, Side {
    int tag;
    Diamond() noexcept : tag(85) {}
    int value() const noexcept override {
        return tag + base;
    }
};
template <class T> static const T *thrown() {
    Record *rec = *__current_exception();
    VERIFY(!__uncaught_exception() && *__current_exception_context());
    VERIFY(rec && rec->code == 0xe06d7363 && rec->count == 4 && rec->info[2]);
    VERIFY(!_IsExceptionObjectToBeDestroyed((void *)rec->info[1]));
    return (const T *)rec->info[1];
}
static void idle() {
    VERIFY(!__uncaught_exception() && !*__current_exception() && !*__current_exception_context());
    VERIFY(live == 0 && cleaned == 1);
    cleaned = copied = 0;
}
static __declspec(noinline) void nonvirtual_ref() {
    try {
        Guard guard;
        throw Pair();
    } catch (const Right &r) {
        const Pair *p = thrown<Pair>();
        VERIFY((Address)&r > (Address)p && static_cast<const Right *>(p) == &r);
        VERIFY(live == 2 && r.b == 37 && r.second() == 138);
        VERIFY(&typeid(r) == &typeid(Pair));
        VERIFY(dynamic_cast<const void *>(&r) == p);
        VERIFY(dynamic_cast<const Left *>(&r) == static_cast<const Left *>(p));
        VERIFY(dynamic_cast<const Pair *>(&r) == p);
    }
}
static __declspec(noinline) void nonvirtual_value() {
    try {
        Guard guard;
        throw Pair();
    } catch (Right r) {
        const Pair *p = thrown<Pair>();
        VERIFY(static_cast<const Right *>(p) != &r && r.b == 37);
        VERIFY(live == 3 && copied == 1 && r.second() == 37);
        VERIFY(&typeid(r) == &typeid(Right));
    }
}
static __declspec(noinline) void pointer_conversion(bool empty) {
    Pair pair;
    Pair *p = empty ? nullptr : &pair;
    try {
        Guard guard;
        throw p;
    } catch (Right *r) {
        VERIFY(r == static_cast<Right *>(p));
        VERIFY(*thrown<Pair *>() == p);
        if (r)
            VERIFY(r->b == 37 && r->second() == 138);
    }
}
static __declspec(noinline) void virtual_ref() {
    try {
        Guard guard;
        throw Diamond();
    } catch (const Root &r) {
        const Diamond *d = thrown<Diamond>();
        VERIFY((Address)&r > (Address)d && static_cast<const Root *>(d) == &r);
        VERIFY(live == 1 && r.base == 9 && r.value() == 94);
        VERIFY(&typeid(r) == &typeid(Diamond));
        VERIFY(dynamic_cast<const void *>(&r) == d);
        VERIFY(dynamic_cast<const Carrier *>(&r) == static_cast<const Carrier *>(d));
        VERIFY(dynamic_cast<const Side *>(&r) == static_cast<const Side *>(d));
    }
}
static __declspec(noinline) void virtual_value() {
    try {
        Guard guard;
        throw Diamond();
    } catch (Carrier r) {
        const Diamond *d = thrown<Diamond>();
        VERIFY(static_cast<const Carrier *>(d) != &r && r.first == 17 && r.base == 9);
        VERIFY(live == 2 && copied == 2 && r.value() == 9);
        VERIFY(&typeid(r) == &typeid(Carrier));
    }
}
static __declspec(noinline) void virtual_pointer(bool empty) {
    Diamond diamond;
    Diamond *d = empty ? nullptr : &diamond;
    try {
        Guard guard;
        throw d;
    } catch (Root *r) {
        VERIFY(r == static_cast<Root *>(d));
        VERIFY(*thrown<Diamond *>() == d);
        if (r)
            VERIFY(r->base == 9 && r->value() == 94);
    }
}
#ifndef OMIT_VFDELTA
static __declspec(noinline) void from_indirect_vfptr(const Carrier *c, const Diamond *d) {
    VERIFY(&typeid(*c) == &typeid(Diamond));
    VERIFY(dynamic_cast<const void *>(c) == d);
    VERIFY(dynamic_cast<const Diamond *>(c) == d);
    VERIFY(dynamic_cast<const Side *>(c) == static_cast<const Side *>(d));
}
#endif
extern "C" void anchor_info();
extern "C" void entry() {
    anchor_info();
    nonvirtual_ref();
    idle();
    nonvirtual_value();
    idle();
    pointer_conversion(false);
    idle();
    pointer_conversion(true);
    idle();
    say("UCRT_FH3_LAYOUT: nonzero offset catches, copy, cross-cast and pointers\n");
    virtual_ref();
    idle();
    say("UCRT_FH3_LAYOUT: virtual base reference and siblings\n");
    virtual_value();
    idle();
    say("UCRT_FH3_LAYOUT: virtual base copy constructor\n");
    virtual_pointer(false);
    idle();
    virtual_pointer(true);
    idle();
    say("UCRT_FH3_LAYOUT: virtual base pointers and null adjustment\n");
#ifndef OMIT_VFDELTA
    {
        Diamond d;
        from_indirect_vfptr(&d, &d);
    }
    VERIFY(!live);
    say("UCRT_FH3_LAYOUT: indirect vfptr cross-cast\n");
#endif
    say("UCRT_FH3_LAYOUT: PASS ALL\n");
    ExitProcess(0);
}
#endif
