/* Freestanding MSVC ABI probe. The compiler emits __C_specific_handler
 * scopes. A tail jump keeps the protected call site and avoids assigning
 * an undocumented prototype to the Wine stub. */
typedef unsigned long DWORD;
typedef unsigned long long ULONG_PTR;
typedef struct {
    DWORD code, flags;
    void *previous, *address;
    DWORD count;
    ULONG_PTR info[15];
} Record;
typedef struct {
    Record *record;
    void *context;
} Pointers;
typedef long (*Handler)(Pointers *);
typedef void *(*Add)(DWORD, Handler);
typedef DWORD (*Remove)(void *);
typedef void (*Raise)(DWORD, DWORD, DWORD, const ULONG_PTR *);
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
void *_exception_info(void);
#pragma intrinsic(_exception_info)
extern void invoke(void *);
__asm__(".text\n.globl invoke\ninvoke:\n jmpq *%rcx\n");

#define REQUIRE(expr) do { if (!(expr)) ExitProcess(__LINE__); } while (0)
#define MAKEINTRESOURCEA(n) ((const char *)(ULONG_PTR)(unsigned short)(n))
#define STUB 0x80000100u
#define REJECTED 0xc0000025u
#define CONTROL 0xe0000001u
enum { CATCH, RESUME_FRAME, RESUME_VEH };
static volatile unsigned mode, first, second, frame, rejected, continued, invalid;
static void *volatile expected;

static int eq(const char *a, const char *b) {
    if ((ULONG_PTR)a <= 65535)
        return 0;
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}

static long observe(Pointers *info) {
    Record *rec = info->record;
    if (rec->code == CONTROL)
        return -1;
    if (rec->code == STUB) {
        ++first;
        if (rec->flags != 1 || rec->count != 2 || rec->previous || rec->address != expected ||
            !eq((const char *)rec->info[0], "gdi32.dll") ||
            (mode == CATCH ? !eq((const char *)rec->info[1], "DwmCreatedBitmapRemotingOutput")
                           : rec->info[1] != 1000))
            ++invalid;
        if (mode == RESUME_VEH) {
            rec->flags = 0; /* A callback cannot turn the stub into a successful API. */
            return -1;
        }
    } else if (rec->code == REJECTED) {
        ++second;
        if (rec->flags != 1 || rec->count != 0)
            ++invalid;
    }
    return 0;
}

static long on_continue(Pointers *info) {
    ++continued;
    if (info->record->code != CONTROL)
        ++invalid;
    return 0;
}

static int filter(Pointers *info) {
    if (info->record->code == STUB) {
        ++frame;
        if (mode == RESUME_FRAME)
            return -1;
    } else if (info->record->code == REJECTED) {
        ++rejected;
    } else {
        ++invalid;
    }
    return 1;
}

__declspec(noinline) static int probe(void *slot, unsigned action) {
    mode = action;
    first = second = frame = rejected = 0;
    expected = slot;
    __try {
        invoke(slot);
        return 0;
    } __except (filter((Pointers *)_exception_info())) {
        return first == 1 && frame == (mode != RESUME_VEH) && second == (mode != CATCH) &&
               rejected == second && continued == 1 && !invalid;
    }
}

void entry(void) {
    void *k = LoadLibraryA("kernel32.dll"), *g = LoadLibraryA("gdi32.dll");
    REQUIRE(k && g);
    Add add_veh = (Add)GetProcAddress(k, "AddVectoredExceptionHandler");
    Add add_vch = (Add)GetProcAddress(k, "AddVectoredContinueHandler");
    Remove remove_veh = (Remove)GetProcAddress(k, "RemoveVectoredExceptionHandler");
    Remove remove_vch = (Remove)GetProcAddress(k, "RemoveVectoredContinueHandler");
    Raise raise = (Raise)GetProcAddress(k, "RaiseException");
    void *named = GetProcAddress(g, "DwmCreatedBitmapRemotingOutput");
    void *ordinal = GetProcAddress(g, MAKEINTRESOURCEA(1000));
    REQUIRE(add_veh && add_vch && remove_veh && remove_vch && raise && named && ordinal);
    REQUIRE(!GetProcAddress(g, "#1000") && named == GetProcAddress(g, MAKEINTRESOURCEA(1014)));
    void *veh = add_veh(1, observe), *vch = add_vch(1, on_continue);
    REQUIRE(veh && vch);
    raise(CONTROL, 0, 0, 0);
    REQUIRE(continued == 1 && !invalid);
    REQUIRE(probe(named, CATCH));
    REQUIRE(probe(ordinal, RESUME_FRAME));
    REQUIRE(probe(ordinal, RESUME_VEH));
    REQUIRE(probe(named, CATCH));
    REQUIRE(remove_vch(vch) && remove_veh(veh));
    static const char msg[] = "PASS exception_resume_seh\n";
    DWORD written = 0;
    REQUIRE(WriteFile(GetStdHandle((DWORD)-11), msg, sizeof(msg) - 1, &written, 0));
    REQUIRE(written == sizeof(msg) - 1);
    ExitProcess(0);
}
