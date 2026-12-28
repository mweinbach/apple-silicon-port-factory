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
static int string_eq(const char *a, const char *b) {
    if (!a || !b)
        return 0;
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}
static int inspect(Record *record) {
    ++filtered;
    if (!record || record->code != 0xe06d7363 || record->count != 4 || record->params[0] != 0x19930520)
        return 0;
    Failure *e = (void *)record->params[1];
    const ThrowInfo *info = (void *)record->params[2];
    const unsigned char *base = (void *)record->params[3];
    if (!e || !info || !base || !info->dtor || !info->catch_array || e->error != 1 || !e->vtable ||
        !e->category || !string_eq(e->message, want_message))
        return 0;
    const char *(*what)(Failure *) = (void *)e->vtable[1];
    const char *(*name)(void *) = (void *)((void **)*e->category)[1];
    if (!what || !name || !string_eq(what(e), want_message) || !string_eq(name(e->category), "iostream"))
        return 0;
    const CatchArray *types = (const void *)(base + info->catch_array);
    if (types->count != 5)
        return 0;
    const char *names[5] = {".?AVfailure@ios_base@std@@", ".?AVsystem_error@std@@", ".?AV_System_error@std@@",
                            ".?AVruntime_error@std@@", ".?AVexception@std@@"};
    for (int i = 0; i < 5; i++) {
        const CatchType *type = (const void *)(base + types->rva[i]);
        if (!type->type || !type->copy_ctor || type->size != (i < 3 ? 40 : 24) ||
            !string_eq((const char *)base + type->type + 16, names[i]))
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
    return filtered == before + 1 && caught == filtered && verified == 1;
}
#define REQUIRE(x)                 \
    do {                           \
        if (!(x))                  \
            ExitProcess(__LINE__); \
    } while (0)
static void probe(const char *dll) {
    void *lib = LoadLibraryA(dll);
    REQUIRE(lib);
    void *(*ctor)(void *) = GetProcAddress(lib, "??0ios_base@std@@IEAA@XZ");
    void (*init)(void *) = GetProcAddress(lib, "?_Init@ios_base@std@@IEAAXXZ");
    void (*dtor)(void *) = GetProcAddress(lib, "??1ios_base@std@@UEAA@XZ");
    Set exceptions = GetProcAddress(lib, "?exceptions@ios_base@std@@QEAAXH@Z");
    Set clear = GetProcAddress(lib, "?clear@ios_base@std@@QEAAXH@Z");
    int (*state)(void *) = GetProcAddress(lib, "?rdstate@ios_base@std@@QEBAHXZ");
    REQUIRE(ctor && init && dtor && exceptions && clear && state);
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
    probe("msvcp140.dll");
    probe("msvcp_win.dll");
    REQUIRE(caught == 4 && filtered == 4);
    static const char result[] = "PASS msvcp_ios_seh\n";
    DWORD written = 0;
    REQUIRE(WriteFile(GetStdHandle((DWORD)-11), result, sizeof(result) - 1, &written, 0));
    ExitProcess(0);
}
