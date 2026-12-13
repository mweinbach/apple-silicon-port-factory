// Win64 ABI and SEH probe for the std::tr1 and std multiprecision helpers.
// Calls use a deliberately odd guest array address. The protected assembly
// call has a named return site so the saved CONTEXT.Rip is directly testable.
typedef unsigned long DWORD;
typedef unsigned long long U64;
typedef unsigned char Byte;
#define IMPORT __declspec(dllimport)
IMPORT void *LoadLibraryA(const char *);
IMPORT void *GetProcAddress(void *, const char *);
IMPORT void *GetStdHandle(DWORD);
IMPORT int WriteFile(void *, const void *, DWORD, DWORD *, void *);
IMPORT __declspec(noreturn) void ExitProcess(DWORD);

static void say(const char *text, DWORD len) {
    DWORD written;
    WriteFile(GetStdHandle((DWORD)-11), text, len, &written, 0);
}
__declspec(noreturn) __declspec(noinline) static void fail(unsigned line) {
    char text[] = "FAIL msvcp_multprec 000\n";
    const unsigned i = sizeof(text) - 5;
    text[i] = (char)('0' + line / 100 % 10);
    text[i + 1] = (char)('0' + line / 10 % 10);
    text[i + 2] = (char)('0' + line % 10);
    say(text, sizeof(text) - 1);
    ExitProcess(line);
}
#define CHECK(expr)         \
    do {                    \
        if (!(expr))        \
            fail(__LINE__); \
    } while (0)
typedef U64 (*Get)(const void *);
typedef void (*Mul)(void *, U64, U64);
typedef void (*Operation)(void *, U64);

typedef struct {
    DWORD code, flags;
    void *next, *address;
    DWORD count;
    U64 params[15];
} Record;
typedef struct {
    Byte prefix[0xf8];
    U64 rip;
} Context;
typedef struct {
    Record *record;
    Context *context;
} Pointers;
extern const Byte mp_continuation[];
extern int mp_call(void *, U64, Operation);
static volatile DWORD received;
static volatile DWORD error;
static Operation target;

__asm__(".text\n.p2align 4\n.globl mp_call\n.seh_proc mp_call\n"
        "mp_call:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler __C_specific_handler,@except,@unwind\n.seh_endprologue\n"
        "mp_begin:\n callq *%r8\n"
        ".globl mp_continuation\nmp_continuation:\n nop\n"
        "mp_end:\n xorl %eax,%eax\n jmp mp_done\n"
        "mp_handler:\n movl $1,%eax\n"
        "mp_done:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva mp_begin,mp_end,mp_filter,mp_handler\n"
        ".text\n.seh_endproc\n");

__declspec(noinline) int mp_filter(Pointers *info, void *frame) {
    (void)frame;
    ++received;
    if (!info || !info->record || !info->context)
        error = 1;
    else if (info->record->code != 0xc0000094UL)
        error = 2;
    else if (info->record->flags || info->record->count)
        error = 3;
    else if (info->record->address != (void *)target)
        error = 4;
    else if (info->context->rip != (U64)mp_continuation)
        error = 5;
    return 1;
}
static U64 word(const Byte *p, int index) {
    U64 v;
    __builtin_memcpy(&v, p + index * 8, 8);
    return v;
}
#define NAME(OP, SUFFIX) early ? "?_MP_" OP "@tr1@std@@" SUFFIX : "?_MP_" OP "@std@@" SUFFIX

__declspec(noinline) static void probe(const char *dll, int early) {
    void *lib = LoadLibraryA(dll);
    CHECK(lib);
    Mul mul = GetProcAddress(lib, NAME("Mul", "YAXQEA_K_K1@Z"));
    Operation add = GetProcAddress(lib, NAME("Add", "YAXQEA_K_K@Z"));
    Operation rem = GetProcAddress(lib, NAME("Rem", "YAXQEA_K_K@Z"));
    Get get = GetProcAddress(lib, NAME("Get", "YA_KQEA_K@Z"));
    CHECK(mul && add && rem && get);
    __declspec(align(8)) Byte bytes[42], copy[42];
    Byte *p = bytes + 1;
    for (unsigned i = 0; i < 42; ++i)
        bytes[i] = 0x9c;
    mul(p, ~0ULL, ~0ULL);
    CHECK(word(p, 0) == 1 && word(p, 1) == 0 && word(p, 2) == 0xfffffffeULL);
    CHECK(word(p, 3) == 0xffffffffULL && word(p, 4) == 0);
    add(p, ~0ULL);
    CHECK(get(p) == 0 && word(p, 2) == 0xffffffffULL && word(p, 3) == 0xffffffffULL);
    for (unsigned i = 0; i < 42; ++i)
        copy[i] = bytes[i];
    target = rem;
    error = received = 0;
    CHECK(mp_call(p, 0, rem) == 1);
    CHECK(received == 1);
    CHECK(error != 1);
    CHECK(error != 2);
    CHECK(error != 3);
    CHECK(error != 4);
    CHECK(error != 5);
    for (unsigned i = 0; i < 42; ++i)
        CHECK(copy[i] == bytes[i]);
    CHECK(mp_call(p, ~0ULL - 58, rem) == 0);
    CHECK(received == 1 && get(p) == 0xd5e);
    for (int i = 1; i < 5; ++i)
        CHECK(word(p, i) == 0);
    U64 seed = 0x123456789abcdef0ULL;
    static const U64 expected[] = {0x146de7005b5dccf0ULL, 0x2ddde2d23a8b4de2ULL, 0xb0229ef540ddb91fULL,
                                   0x826eb87386fe7267ULL, 0xcf9ebde07a4c2832ULL, 0xfab6b2da17317656ULL};
    for (unsigned i = 0; i < sizeof(expected) / sizeof(U64); ++i) {
        mul(p, seed, 6364136223846793005ULL);
        add(p, 1442695040888963407ULL);
        rem(p, ~0ULL - 58);
        seed = get(p);
        CHECK(seed == expected[i]);
    }
    CHECK(bytes[0] == 0x9c && bytes[41] == 0x9c);
}
void entry(void) {
    probe("msvcp140.dll", 0);
    probe("msvcp_win.dll", 0);
    probe("msvcp90.dll", 1);
    probe("msvcp100.dll", 1);
    probe("msvcp110.dll", 0);
    probe("msvcp120.dll", 0);
    const char message[] = "PASS msvcp_multprec\n";
    say(message, sizeof(message) - 1);
    ExitProcess(0);
}
