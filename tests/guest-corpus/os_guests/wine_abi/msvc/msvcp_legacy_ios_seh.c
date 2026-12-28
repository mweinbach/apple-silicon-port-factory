// Freestanding x64 MSVC SEH test. No compiler CRT is required.
// These signatures use the LLP64 Windows model.
typedef unsigned long DWORD;
typedef unsigned long long Address;
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
void *_exception_info(void);
#pragma intrinsic(_exception_info)

typedef struct {
    DWORD code, flags;
    void *record;
    void *pc;
    DWORD count;
    Address params[15];
} Record;
typedef struct {
    Record *record;
    void *context;
} Pointers;
typedef struct {
    void **vtable;
    const char *message;
    Address owns_message;
    int error;
    void **category;
} Failure;
typedef struct {
    DWORD attributes, dtor, compat, catch_array;
} ThrowInfo;
typedef struct {
    DWORD count, rva[5];
} CatchArray;
typedef struct {
    DWORD flags, type;
    int offsets[3], size;
    DWORD copy_ctor;
} CatchType;
static volatile int filtered, caught, verified;
static const char *want_message;
static int version;
static int string_eq(const char *a, const char *b) {
    if (!a || !b)
        return 0;
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}
// Materialize each catchable base by value through the actual PE64 RVAs.
// Keep the copies across unwind, then check the sliced type and destroy
// them through the copied object's virtual deleting destructor (flags 0).
typedef struct {
    DWORD signature, offset, displacement, type, hierarchy, self;
} CompleteObject;
static unsigned char copies[5][66];
static unsigned char copy_sizes[5];
static const char *copy_names[5];
static unsigned copy_count;
static volatile unsigned checked_copies;
static void **load_table(const unsigned char *raw) {
    void **result;
    for (unsigned i = 0; i < sizeof(result); ++i)
        ((unsigned char *)&result)[i] = raw[i];
    return result;
}
static int copy_catch(const unsigned char *base, const CatchType *type, Failure *e, const char *name) {
    if (copy_count >= 5 || type->size < 24 || type->size > 64)
        return 0;
    unsigned char *storage = copies[copy_count], *obj = storage + 1;
    for (int i = 0; i < 66; ++i)
        storage[i] = 0xa5;
    void *(*ctor)(void *, const void *) = (void *)(base + type->copy_ctor);
    if (ctor(obj, e) != obj || !load_table(obj))
        return 0;
    copy_sizes[copy_count] = (unsigned char)type->size;
    copy_names[copy_count++] = name;
    return 1;
}
static int destroy_catches(void) {
    if (!copy_count)
        return 0;
    for (unsigned i = 0; i < copy_count; ++i) {
        unsigned char *storage = copies[i], *obj = storage + 1;
        void **vptr = load_table(obj);
        if (!vptr || !vptr[0] || !vptr[1] || !vptr[-1])
            return 0;
        const CompleteObject *loc = vptr[-1];
        if (loc->signature != 1 || loc->offset || loc->displacement || !loc->self || !loc->type)
            return 0;
        const char *dynamic_type = (const char *)loc - loc->self + loc->type + 16;
        if (!string_eq(dynamic_type, copy_names[i]))
            return 0;
        const char *(*what)(const void *) = vptr[1];
        const char *expected = want_message;
        if (i + 1 == copy_count && version <= 90)
            expected = version == 60 ? "" : "Unknown exception";
        if (!string_eq(what(obj), expected))
            return 0;
        void *(*dtor)(void *, DWORD) = vptr[0];
        if (dtor(obj, 0) != obj || storage[0] != 0xa5)
            return 0;
        for (int j = 1 + copy_sizes[i]; j < 66; ++j)
            if (storage[j] != 0xa5)
                return 0;
        ++checked_copies;
    }
    return 1;
}
static int inspect(Record *record) {
    copy_count = 0;
    ++filtered;
    if (!record || record->code != 0xe06d7363 || record->count != 4 || record->params[0] != 0x19930520)
        return 0;
    Failure *e = (void *)record->params[1];
    const ThrowInfo *info = (void *)record->params[2];
    const unsigned char *base = (void *)record->params[3];
    if (!e || !info || !base || !info->dtor || !info->catch_array || !e->vtable)
        return 0;
    const char *(*what)(Failure *) = (void *)e->vtable[1];
    if (!what || !string_eq(what(e), want_message))
        return 0;
    if (version >= 100) {
        if (e->error != 1 || !e->category || !string_eq(e->message, want_message))
            return 0;
        const char *(*name)(void *) = (void *)((void **)*e->category)[1];
        if (!name || !string_eq(name(e->category), "iostream"))
            return 0;
    }
    const CatchArray *types = (const void *)(base + info->catch_array);
    DWORD count = version <= 90 ? 3 : version < 120 ? 4 : 5;
    if (types->count != count)
        return 0;
    for (DWORD i = 0; i < count; i++) {
        const CatchType *type = (const void *)(base + types->rva[i]);
        const char *name = i == 0           ? ".?AVfailure@ios_base@std@@"
                           : i + 1 == count ? (version == 60 ? ".?AVexception@@" : ".?AVexception@std@@")
                           : i + 2 == count ? ".?AVruntime_error@std@@"
                           : i == 1         ? ".?AVsystem_error@std@@"
                                            : ".?AV_System_error@std@@";
        int size = version <= 90 ? (i + 1 == count  ? 24
                                    : version == 60 ? 56
                                                    : 64)
                                 : (i + 2 >= count ? 24 : 40);
        if (!type->type || !type->copy_ctor || type->size != size ||
            !string_eq((const char *)base + type->type + 16, name))
            return 0;
        if (!copy_catch(base, type, e, name))
            return 0;
    }
    return 1;
}
static int filter(Pointers *ptrs) {
    if (!ptrs || !ptrs->record || ptrs->record->code != 0xe06d7363)
        return 0;
    verified = inspect(ptrs->record);
    return 1;
}
typedef void (*Set)(void *, int);
static void (*clear_rethrow)(void *, int, unsigned char);
static void clear(void *ios, int state) {
    clear_rethrow(ios, state, 0);
}
static __declspec(noinline) int test_throw(Set set, void *ios, int bits, const char *message) {
    int before = filtered;
    want_message = message;
    verified = 0;
    __try {
        set(ios, bits);
        return 0;
    } __except (filter((Pointers *)_exception_info())) {
        ++caught;
    }
    return filtered == before + 1 && caught == filtered && verified == 1 && destroy_catches();
}
#define REQUIRE(x)                 \
    do {                           \
        if (!(x))                  \
            ExitProcess(__LINE__); \
    } while (0)
static void probe(const char *dll, int v) {
    version = v;
    void *lib = LoadLibraryA(dll);
    REQUIRE(lib);
    void *(*ctor)(void *) = GetProcAddress(lib, "??0ios_base@std@@IEAA@XZ");
    void (*init)(void *) = GetProcAddress(lib, "?_Init@ios_base@std@@IEAAXXZ");
    void (*dtor)(void *) = GetProcAddress(lib, "??1ios_base@std@@UEAA@XZ");
    Set exceptions = GetProcAddress(lib, "?exceptions@ios_base@std@@QEAAXH@Z");
    clear_rethrow = GetProcAddress(lib, "?clear@ios_base@std@@QEAAXH_N@Z");
    int (*state)(void *) = GetProcAddress(lib, "?rdstate@ios_base@std@@QEBAHXZ");
    REQUIRE(ctor && init && dtor && exceptions && clear_rethrow && state);
    unsigned char raw[80];
    void *ios = raw + 3;
    REQUIRE(ctor(ios) == ios);
    init(ios);
    exceptions(ios, 2);
    clear(ios, 1); // eofbit does not intersect the mask
    REQUIRE(state(ios) == 1 && filtered == caught);
    REQUIRE(test_throw(clear, ios, 2, "failbit is set"));
    REQUIRE(state(ios) == 2);
    exceptions(ios, 0);
    clear(ios, 4);
    REQUIRE(test_throw(exceptions, ios, 4, "badbit is set"));
    REQUIRE(state(ios) == 4);
    exceptions(ios, 0);
    clear(ios, 0);
    dtor(ios);
}
void entry(void) {
    probe("msvcp60.dll", 60);
    probe("msvcp80.dll", 80);
    probe("msvcp90.dll", 90);
    probe("msvcp100.dll", 100);
    probe("msvcp110.dll", 110);
    probe("msvcp120.dll", 120);
    REQUIRE(caught == 12 && filtered == 12 && checked_copies == 44);
    static const char result[] = "PASS msvcp_legacy_ios_seh\n";
    DWORD written = 0;
    REQUIRE(WriteFile(GetStdHandle((DWORD)-11), result, sizeof(result) - 1, &written, 0));
    ExitProcess(0);
}
