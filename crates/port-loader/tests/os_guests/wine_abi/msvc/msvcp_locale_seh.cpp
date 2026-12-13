// Freestanding Win64 SEH probe for the MSVC bad-locale-name paths.
// Build with build_seh.sh. Check both null arguments and rejected names.
using Word = unsigned long;
using Address = unsigned long long;
extern "C" {
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) void *GetStdHandle(Word);
__declspec(dllimport) int WriteFile(void *, const void *, Word, Word *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(Word);
void *_exception_info();
}
#pragma intrinsic(_exception_info)

struct Record {
    Word code, flags;
    void *linked, *pc;
    Word count;
    Address params[15];
};
struct Pointers {
    Record *record;
    void *context;
};
struct ThrowInfo {
    Word attrs, dtor, compat, types;
};
struct Types {
    Word count, entries[3];
};
struct CatchType {
    Word flags, type;
    int offsets[3];
    Word size, copy;
};
using Throw = void (*)(const char *);
using Construct = void *(*)(void *, const char *);
using Repeat = void *(*)(void *, Address, unsigned char, const void *);
using Assign = void *(*)(void *, const char *, Address);
using Access = const char *(*)(const void *);
using Named = void *(*)(void *, const char *, int);
using Replace = void *(*)(void *, const void *, const char *, int);
using Destroy = void (*)(void *);
using What = const char *(*)(void *);
static volatile int seen, caught, verified;
static int version;
static volatile int length_error;
static constexpr char text[] = "bad locale name";

static bool equal(const char *x, const char *y) {
    if (!x || !y)
        return false;
    while (*x && *x == *y) {
        ++x;
        ++y;
    }
    return *x == *y;
}
static bool inspect(Record *e) {
    if (e->count != 4 || e->params[0] != 0x19930520)
        return false;
    void *object = reinterpret_cast<void *>(e->params[1]);
    const auto *info = reinterpret_cast<const ThrowInfo *>(e->params[2]);
    const auto *base = reinterpret_cast<const unsigned char *>(e->params[3]);
    if (!object || !base || !info || !info->dtor || !info->types)
        return false;
    const auto *types = reinterpret_cast<const Types *>(base + info->types);
    if (types->count != (length_error ? 3u : 2u))
        return false;
    const auto *derived = reinterpret_cast<const CatchType *>(base + types->entries[0]);
    const auto *except = reinterpret_cast<const CatchType *>(base + types->entries[types->count - 1]);
    const Word expected = version == 60 ? 56 : version < 100 ? 64 : 24;
    if (!derived->type || !except->type || !derived->copy || !except->copy || derived->size != expected ||
        except->size != 24)
        return false;
    const char *type = length_error ? ".?AVlength_error@std@@" : ".?AVruntime_error@std@@";
    if (!equal(reinterpret_cast<const char *>(base + derived->type + 16), type) ||
        !equal(reinterpret_cast<const char *>(base + except->type + 16),
               version == 60 ? ".?AVexception@@" : ".?AVexception@std@@"))
        return false;
    if (length_error) {
        const auto *logic = reinterpret_cast<const CatchType *>(base + types->entries[1]);
        if (logic->size != expected || !logic->type || !logic->copy ||
            !equal(reinterpret_cast<const char *>(base + logic->type + 16), ".?AVlogic_error@std@@"))
            return false;
    }
    auto **table = *reinterpret_cast<void ***>(object);
    if (!table || !table[1])
        return false;
    return equal(reinterpret_cast<What>(table[1])(object), length_error ? "string too long" : text);
}
static int filter(Pointers *p) {
    if (!p || !p->record || p->record->code != 0xe06d7363)
        return 0;
    seen = seen + 1;
    verified = inspect(p->record);
    return 1;
}
__declspec(noinline) static bool catches(Throw raise, Construct ctor, void *out) {
    const int before = seen;
    verified = 0;
    __try {
        if (raise)
            raise(text);
        else
            ctor(out, nullptr);
        return false;
    } __except (filter(static_cast<Pointers *>(_exception_info()))) {
        caught = caught + 1;
    }
    return seen == before + 1 && seen == caught && verified == 1;
}
__declspec(noinline) static bool reject(Named named, Replace replace, void *out, const void *src,
                                        const char *name) {
    const int before = seen;
    verified = 0;
    __try {
        if (src)
            replace(out, src, name, 8);
        else
            named(out, name, 8);
        return false;
    } __except (filter(static_cast<Pointers *>(_exception_info()))) {
        caught = caught + 1;
    }
    return seen == before + 1 && seen == caught && verified == 1;
}
__declspec(noinline) static bool oversized(Repeat repeat, Assign assign, void *out) {
    const int before = seen;
    verified = 0;
    length_error = 1;
    __try {
        if (repeat)
            repeat(out, ~Address(0), 'q', nullptr);
        else
            assign(out, "q", ~Address(0));
        return false;
    } __except (filter(static_cast<Pointers *>(_exception_info()))) {
        caught = caught + 1;
    }
    length_error = 0;
    return seen == before + 1 && seen == caught && verified == 1;
}
#define REQUIRE(expr)              \
    do {                           \
        if (!(expr))               \
            ExitProcess(__LINE__); \
    } while (0)
static void probe(const char *name, int ver) {
    version = ver;
    void *lib = LoadLibraryA(name);
    REQUIRE(lib);
    if (ver >= 100) {
        auto raise = reinterpret_cast<Throw>(GetProcAddress(lib, "?_Xruntime_error@std@@YAXPEBD@Z"));
        REQUIRE(raise && catches(raise, nullptr, nullptr));
    }
    auto ctor = reinterpret_cast<Construct>(GetProcAddress(lib, "??0_Locinfo@std@@QEAA@PEBD@Z"));
    auto dtor = reinterpret_cast<Destroy>(GetProcAddress(lib, "??1_Locinfo@std@@QEAA@XZ"));
    REQUIRE(ctor && dtor);
    unsigned char mem[170];
    const int size = ver == 60 ? 136 : ver < 100 ? 168 : ver == 100 ? 72 : 104;
    mem[0] = 0xa5;
    mem[size + 1] = 0x5a;
    REQUIRE(catches(nullptr, ctor, mem + 1));
    REQUIRE(ctor(mem + 1, "C") == mem + 1);
    dtor(mem + 1);
    REQUIRE(mem[0] == 0xa5 && mem[size + 1] == 0x5a);
    if (ver < 100) {
        auto named = reinterpret_cast<Named>(GetProcAddress(lib, "??0locale@std@@QEAA@PEBDH@Z"));
        auto replace = reinterpret_cast<Replace>(GetProcAddress(lib, "??0locale@std@@QEAA@AEBV01@PEBDH@Z"));
        auto destroy = reinterpret_cast<Destroy>(GetProcAddress(lib, "??1locale@std@@QEAA@XZ"));
        REQUIRE(named && replace && destroy);
        unsigned char other[10];
        mem[9] = 0xb4;
        other[0] = 0x8c;
        other[9] = 0xc8;
        REQUIRE(reject(named, replace, mem + 1, nullptr, nullptr));
        REQUIRE(reject(named, replace, mem + 1, nullptr, "not_a_real_locale_xyz"));
        REQUIRE(named(mem + 1, "C", 8) == mem + 1);
        REQUIRE(reject(named, replace, other + 1, mem + 1, "not_a_real_locale_xyz"));
        REQUIRE(replace(other + 1, mem + 1, "C", 8) == other + 1);
        destroy(mem + 1);
        destroy(other + 1);
        REQUIRE(mem[0] == 0xa5 && mem[9] == 0xb4 && other[0] == 0x8c && other[9] == 0xc8);
#define STR "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@"
        auto repeat =
            reinterpret_cast<Repeat>(GetProcAddress(lib, "??0" STR "QEAA@_KDAEBV?$allocator@D@1@@Z"));
        auto assign = reinterpret_cast<Assign>(GetProcAddress(lib, "?assign@" STR "QEAAAEAV12@PEBD_K@Z"));
        auto access = reinterpret_cast<Access>(GetProcAddress(lib, "?c_str@" STR "QEBAPEBDXZ"));
        auto release = reinterpret_cast<Destroy>(GetProcAddress(lib, "??1" STR "QEAA@XZ"));
        REQUIRE(repeat && assign && access && release);
        mem[41] = 0xe1;
        REQUIRE(oversized(repeat, nullptr, mem + 1));
        REQUIRE(repeat(mem + 1, 4, 'q', nullptr) == mem + 1);
        REQUIRE(oversized(nullptr, assign, mem + 1));
        REQUIRE(equal(access(mem + 1), "qqqq"));
        release(mem + 1);
        REQUIRE(mem[0] == 0xa5 && mem[41] == 0xe1);
    }
}
extern "C" __declspec(noreturn) void entry() {
    probe("msvcp100.dll", 100);
    probe("msvcp110.dll", 110);
    probe("msvcp120.dll", 120);
    probe("msvcp140.dll", 140);
    probe("msvcp_win.dll", 140);
    REQUIRE(caught == 10);
    probe("msvcp60.dll", 60);
    probe("msvcp80.dll", 80);
    probe("msvcp90.dll", 90);
    REQUIRE(caught == 28);
    static constexpr char result[] = "PASS msvcp_locale_seh\n";
    Word done = 0;
    REQUIRE(WriteFile(GetStdHandle(Word(-11)), result, sizeof(result) - 1, &done, nullptr));
    ExitProcess(0);
}
