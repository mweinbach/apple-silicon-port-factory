// The same object graph is compiled for the host as a language-level
// cross-check and as a freestanding Win64 MSVC-ABI PE. No library C++ code.
#ifdef _WIN32
using DWORD = unsigned long;
extern "C" {
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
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
extern "C" void anchor_info();
template <unsigned N> void say(const char (&s)[N]) {
    DWORD written = 0;
    if (!WriteFile(GetStdHandle((DWORD)-11), s, N - 1, &written, nullptr) || written != N - 1)
        ExitProcess(251);
}
#endif
#else
extern "C" int puts(const char *);
template <unsigned N> void say(const char (&s)[N]) {
    puts(s);
}
#endif
#ifndef TYPE_INFO_ANCHOR
#define CHECK(expr)                   \
    do {                              \
        if (!(expr)) {                \
            say("FAIL: " #expr "\n"); \
            ++errors;                 \
        }                             \
    } while (0)
static int errors;
template <class T, class S> static __attribute__((noinline)) T *as(S *p) {
    return dynamic_cast<T *>(p);
}
struct Base {
    virtual int value() const {
        return 11;
    }
};
struct Chain : Base {
    int value() const override {
        return 22;
    }
};
struct Left : Chain {};
struct Right : Chain {};
struct Peer {
    virtual int tag() const {
        return 44;
    }
};
struct Both : Left, Right, Peer {};
struct Hidden : private Base {
    Base *leak() {
        return this;
    }
};
struct Secret : Hidden, Peer {};
struct Shield : private Chain {
    Base *source() {
        return this;
    }
    Chain *owner() {
        return this;
    }
};
struct Opaque : Shield, Peer {};
struct Shared {
    virtual int value() const {
        return 77;
    }
};
struct Fork : virtual Shared {};
struct First : Fork {};
struct Second : Fork {};
struct Diamond : First, Second, Peer {};
struct Single : private Base {
    Base *source() {
        return this;
    }
};

static void run() {
    Both both;
    Base *left = static_cast<Left *>(&both);
    Base *right = static_cast<Right *>(&both);
    Peer *peer = &both;
    CHECK(left != right);
    CHECK(as<Chain>(left) == static_cast<Left *>(&both));
    CHECK(as<Chain>(right) == static_cast<Right *>(&both));
    CHECK(as<Chain>(peer) == nullptr);
    CHECK(as<Base>(peer) == nullptr);
    CHECK(as<Right>(left) == static_cast<Right *>(&both));
    CHECK(as<Left>(right) == static_cast<Left *>(&both));
    CHECK(as<Both>(right) == &both && as<Both>(left) == &both);
    CHECK(as<void>(right) == &both);
    Secret secret;
    Base *hidden = secret.leak();
    CHECK(!as<Hidden>(hidden));
    CHECK(!as<Secret>(hidden));
    CHECK(!as<Peer>(hidden));
    CHECK(as<void>(hidden) == &secret);
    Opaque opaque;
    Base *inside = opaque.source();
    CHECK(as<Chain>(inside) == opaque.owner());
    CHECK(!as<Shield>(inside));
    CHECK(!as<Opaque>(inside));
    CHECK(!as<Peer>(inside));
    Single single;
    CHECK(!as<Single>(single.source()));
    Diamond diamond;
    Shared *common = &diamond;
    CHECK(!as<Fork>(common));
    CHECK(as<First>(common) == static_cast<First *>(&diamond));
    CHECK(as<Second>(common) == static_cast<Second *>(&diamond));
    CHECK(as<Peer>(common) == static_cast<Peer *>(&diamond));
    CHECK(as<Diamond>(common) == &diamond);
    CHECK(as<void>(common) == &diamond);
    CHECK(as<Shared>(static_cast<Peer *>(&diamond)) == common);
    CHECK(!as<Fork>(static_cast<Peer *>(&diamond)));
    if (!errors)
        say("VCRT_RTTI_GRAPH: PASS ALL\n");
}
#ifdef _WIN32
extern "C" void entry() {
    anchor_info();
    run();
    ExitProcess(errors);
}
#else
int main() {
    run();
    return errors;
}
#endif
#endif
