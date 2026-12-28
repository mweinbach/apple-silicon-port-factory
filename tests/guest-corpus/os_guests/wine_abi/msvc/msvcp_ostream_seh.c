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
static volatile int locked, unlocked, state_at_unlock, syncs;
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
    if (locked != unlocked)
        return 0;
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
#define STREAM "?$basic_ostream@DU?$char_traits@D@std@@@std@@"
#define SB "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define SB_ARG "PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@"
#define BIND(TYPE, FN, NAME, ...)                        \
    TYPE (*FN)(__VA_ARGS__) = GetProcAddress(lib, NAME); \
    REQUIRE(FN)
typedef unsigned char Byte;
static void *(*transfer)(void *, void *);
static void *(*flush)(void *);
static void *(*insert_number)(void *, int);
static void *input, *sink, *redirect_target;
static Byte *current;
static void enter_buf(void *buf) {
    REQUIRE(buf == sink && locked == unlocked);
    ++locked;
}
static void leave_buf(void *buf) {
    REQUIRE(buf == sink && locked == unlocked + 1);
    state_at_unlock = current[0x10 + 0x10];
    ++unlocked;
}
static int fail_sync(void *buf) {
    REQUIRE(buf == sink);
    ++syncs;
    return -1;
}
static void *redirect(void *stream) {
    REQUIRE(stream == current);
    return redirect_target;
}
static void invoke(void *this, int op) {
    if (op == 0)
        transfer(this, input);
    else if (op == 1)
        transfer(this, 0);
    else if (op == 2)
        flush(this);
    else
        insert_number(this, 73);
}
static void copy(void *dst, const void *src, unsigned n) {
    Byte *p = dst;
    const Byte *q = src;
    for (unsigned i = 0; i < n; ++i)
        p[i] = q[i];
}
static void probe(const char *dll) {
    void *lib = LoadLibraryA(dll);
    REQUIRE(lib);
    BIND(void *, buf_init, "??0" SB "IEAA@XZ", void *);
    BIND(void, buf_free, "??1" SB "UEAA@XZ", void *);
    BIND(void, setg, "?setg@" SB "IEAAXPEAD00@Z", void *, Byte *, Byte *, Byte *);
    BIND(void, setp, "?setp@" SB "IEAAXPEAD0@Z", void *, Byte *, Byte *);
    BIND(int, peek, "?sgetc@" SB "QEAAHXZ", void *);
    BIND(void *, ctor, "??0" STREAM "QEAA@" SB_ARG "_N@Z", void *, void *, Byte, int);
    BIND(void, dtor, "??_D" STREAM "QEAAXXZ", void *);
    BIND(void *, stream_manip, "??6" STREAM "QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", void *, void *(*)(void *));
    BIND(void, suffix, "?_Osfx@" STREAM "QEAAXXZ", void *);
    BIND(int, flags, "?flags@ios_base@std@@QEAAHH@Z", void *, int);
    BIND(void, exceptions, "?exceptions@ios_base@std@@QEAAXH@Z", void *, int);
    BIND(void, setstate, "?setstate@ios_base@std@@QEAAXH@Z", void *, int);
    BIND(void, clear, "?clear@ios_base@std@@QEAAXH@Z", void *, int);
    BIND(int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    BIND(long long, width, "?width@ios_base@std@@QEAA_J_J@Z", void *, long long);
    transfer = GetProcAddress(lib, "??6" STREAM "QEAAAEAV01@" SB_ARG "@Z");
    flush = GetProcAddress(lib, "?flush@" STREAM "QEAAAEAV12@XZ");
    insert_number = GetProcAddress(lib, "??6" STREAM "QEAAAEAV01@H@Z");
    REQUIRE(transfer && flush && insert_number);

    Byte buffer[106], source[106], stream[114], target[114];
    Byte out[4] = {0xad, 0xad, 0xad, 0xad}, in[1] = {0xff};
    current = stream + 1;
    void *ios = current + 16;
    input = buf_init(source + 1);
    sink = buf_init(buffer + 1);
    REQUIRE(input == source + 1 && sink == buffer + 1);
    REQUIRE(ctor(current, sink, 0, 1) == current);
    redirect_target = ctor(target + 1, sink, 0, 1);
    REQUIRE(redirect_target == target + 1 && stream_manip(current, redirect) == redirect_target);

    void **original, *slots[15], **table = slots;
    copy(&original, sink, sizeof(original));
    copy(slots, original, sizeof(slots));
    slots[1] = enter_buf;
    slots[2] = leave_buf;
    slots[13] = fail_sync;
    copy(sink, &table, sizeof(table));
    syncs = locked = unlocked = 0;

    // Empty source. failbit is visible to _Unlock before the handler runs.
    exceptions(ios, 2);
    REQUIRE(width(ios, 19) == 0);
    REQUIRE(test_throw(invoke, current, 0, "failbit is set"));
    REQUIRE(state(ios) == 2 && state_at_unlock == 2 && width(ios, 0) == 0);
    REQUIRE(locked == 1 && unlocked == 1);
    REQUIRE(test_throw(setstate, ios, 0, "failbit is set"));
    REQUIRE(state(ios) == 2);
    clear(ios, 0);

    // No output space. Preserve the input character on the first failed
    // insertion and report both failbit and badbit.
    setg(input, in, in, in + 1);
    REQUIRE(test_throw(invoke, current, 0, "failbit is set"));
    REQUIRE(state(ios) == 6 && state_at_unlock == 6 && peek(input) == 255);
    REQUIRE(locked == 2 && unlocked == 2);
    clear(ios, 0);
    setp(sink, out + 1, out + 3);
    REQUIRE(transfer(current, input) == current);
    REQUIRE(state(ios) == 0 && peek(input) == -1 && out[1] == 255);
    REQUIRE(out[0] == 0xad && out[2] == 0xad && out[3] == 0xad);

    exceptions(ios, 4);
    REQUIRE(test_throw(invoke, current, 1, "badbit is set"));
    REQUIRE(state(ios) == 4 && locked == 4 && unlocked == 4);
    clear(ios, 0);
    REQUIRE(test_throw(invoke, current, 2, "badbit is set"));
    REQUIRE(state(ios) == 4 && locked == 5 && unlocked == 5 && syncs == 1);
    clear(ios, 0);
    REQUIRE(flags(ios, 0x203) == 0x201);
    // _Osfx catches a failed unitbuf flush, keeping the badbit visible.
    suffix(current);
    REQUIRE(state(ios) == 4 && syncs == 2 && locked == 5 && unlocked == 5);
    // A failed numeric sentry skips num_put, preserving the pending
    // width, then calls setstate(0) to recheck the old exception mask.
    REQUIRE(width(ios, 27) == 0);
    REQUIRE(test_throw(invoke, current, 3, "badbit is set"));
    REQUIRE(state(ios) == 4 && state_at_unlock == 4 && locked == 6 && unlocked == 6);
    REQUIRE(syncs == 2 && width(ios, 0) == 27 && out[2] == 0xad);
    exceptions(ios, 0);
    copy(sink, &original, sizeof(original));
    dtor(current);
    dtor(redirect_target);
    buf_free(input);
    buf_free(sink);
}
void entry(void) {
    probe("msvcp140.dll");
    probe("msvcp_win.dll");
    REQUIRE(filtered == 12 && caught == 12);
    static const char result[] = "PASS msvcp_ostream_seh\n";
    DWORD written = 0;
    REQUIRE(WriteFile(GetStdHandle((DWORD)-11), result, sizeof(result) - 1, &written, 0));
    ExitProcess(0);
}
