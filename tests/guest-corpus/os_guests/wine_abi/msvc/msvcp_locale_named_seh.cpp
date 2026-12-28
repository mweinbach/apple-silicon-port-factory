// On Win64 a null name must propagate _Locinfo's runtime_error.
// Build freestanding with clang++ -fexceptions -fno-cxx-exceptions.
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
    Word count, entries[2];
};
struct CatchType {
    Word flags, type;
    int offsets[3];
    Word size, copy;
};
using Create = void *(*)(void *, const char *, Address);
using CreatePunct90 = void *(*)(void *, const char *, Address, bool);
using Destroy = void (*)(void *);
using What = const char *(*)(void *);
static volatile int seen, caught, verified;
static Word expected_size;

static bool equal(const char *a, const char *b) {
    if (!a || !b)
        return false;
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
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
    if (types->count != 2)
        return false;
    const auto *derived = reinterpret_cast<const CatchType *>(base + types->entries[0]);
    const auto *except = reinterpret_cast<const CatchType *>(base + types->entries[1]);
    if (!derived->type || !except->type || !derived->copy || !except->copy ||
        derived->size != expected_size || except->size != 24)
        return false;
    if (!equal(reinterpret_cast<const char *>(base + derived->type + 16), ".?AVruntime_error@std@@") ||
        !equal(reinterpret_cast<const char *>(base + except->type + 16), ".?AVexception@std@@"))
        return false;
    void **table = *reinterpret_cast<void ***>(object);
    return table && table[1] && equal(reinterpret_cast<What>(table[1])(object), "bad locale name");
}

static int filter(Pointers *p) {
    if (!p || !p->record || p->record->code != 0xe06d7363)
        return 0;
    seen = seen + 1;
    verified = inspect(p->record);
    return 1;
}

__declspec(noinline) static bool rejects(void *method, void *out, bool punct90) {
    const int before = seen;
    verified = 0;
    __try {
        if (punct90)
            reinterpret_cast<CreatePunct90>(method)(out, nullptr, 7, false);
        else
            reinterpret_cast<Create>(method)(out, nullptr, 7);
        return false;
    } __except (filter(static_cast<Pointers *>(_exception_info()))) {
        caught = caught + 1;
    }
    return seen == before + 1 && seen == caught && verified == 1;
}

#define REQUIRE(expr)              \
    do {                           \
        if (!(expr))               \
            ExitProcess(__LINE__); \
    } while (0)
static void facet(void *dll, const char *ctor, const char *dtor, Word size, bool punct90) {
    void *method = GetProcAddress(dll, ctor);
    auto destroy = reinterpret_cast<Destroy>(GetProcAddress(dll, dtor));
    REQUIRE(method && destroy);
    alignas(8) unsigned char bytes[50];
    bytes[0] = 0xa5;
    bytes[size + 1] = 0x5a;
    void *out = bytes + 1;
    REQUIRE(rejects(method, out, punct90));
    REQUIRE(bytes[0] == 0xa5 && bytes[size + 1] == 0x5a);
    if (punct90)
        REQUIRE(reinterpret_cast<CreatePunct90>(method)(out, "C", 7, false) == out);
    else
        REQUIRE(reinterpret_cast<Create>(method)(out, "C", 7) == out);
    REQUIRE(bytes[9] == 7);
    destroy(out);
    REQUIRE(bytes[0] == 0xa5 && bytes[size + 1] == 0x5a);
}

#define TIME(C) "?$time_put@" C "V?$ostreambuf_iterator@" C "U?$char_traits@" C "@std@@@std@@@std@@"
#define FACET(NAME, SIZE) facet(dll, "??0" NAME "IEAA@PEBD_K@Z", "??1" NAME "MEAA@XZ", SIZE, false)
#define PUNCT90(C) \
    facet(dll, "??0?$numpunct@" C "@std@@IEAA@PEBD_K_N@Z", "??1?$numpunct@" C "@std@@MEAA@XZ", 48, true)
static void probe(const char *name, int version) {
    void *dll = LoadLibraryA(name);
    REQUIRE(dll);
    expected_size = version < 100 ? 64 : 24;
    if (version < 100) {
        FACET("?$collate@D@std@@", 24);
        FACET("?$collate@G@std@@", 24);
        FACET("?$collate@_W@std@@", 24);
        if (version == 80) {
            FACET("?$numpunct@D@std@@", 48);
            FACET("?$numpunct@G@std@@", 48);
            FACET("?$numpunct@_W@std@@", 48);
        } else {
            PUNCT90("D");
            PUNCT90("G");
            PUNCT90("_W");
        }
    }
    FACET(TIME("G"), version <= 100 ? 32 : 24);
    FACET(TIME("_W"), version <= 100 ? 32 : 24);
}

extern "C" __declspec(noreturn) void entry() {
    probe("msvcp80.dll", 80);
    probe("msvcp90.dll", 90);
    probe("msvcp100.dll", 100);
    probe("msvcp110.dll", 110);
    probe("msvcp120.dll", 120);
    probe("msvcp140.dll", 140);
    probe("msvcp_win.dll", 140);
    REQUIRE(caught == 26);
    static constexpr char result[] = "PASS msvcp_locale_named_seh\n";
    Word done = 0;
    REQUIRE(WriteFile(GetStdHandle(Word(-11)), result, sizeof(result) - 1, &done, nullptr));
    ExitProcess(done == sizeof(result) - 1 ? 0 : 1);
}
