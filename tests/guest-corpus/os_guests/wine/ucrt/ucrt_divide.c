#undef _WIN32_WINNT
#include "check.h"

/* Exercise the public aggregate ABI with typed calls, then issue the same
 * indirect calls inside one real x64 __except scope. For div/ldiv poison
 * every unused upper half. For lldiv/imaxdiv pass an odd result address. */
typedef struct {
    int32_t q, r;
} Pair32;
typedef struct {
    int64_t q, r;
} Pair64;
typedef Pair32(__cdecl *Divide32)(int32_t, int32_t);
typedef Pair64(__cdecl *Divide64)(int64_t, int64_t);
static int(__cdecl *seh)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile DWORD code;
static volatile int received;
static volatile int bad;
FARPROC divide_entry;
extern int divide_under_seh(uintptr_t, uintptr_t, uintptr_t);

__asm__(".text\n.p2align 4\n.globl divide_under_seh\n.seh_proc divide_under_seh\n"
        "divide_under_seh:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler divide_seh,@except,@unwind\n.seh_endprologue\n"
        "divide_begin:\n callq *divide_entry(%rip)\n nop\n"
        "divide_end:\n xorl %eax,%eax\n jmp divide_done\n"
        "divide_caught:\n movl $1,%eax\n"
        "divide_done:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva divide_begin,divide_end\n.long 1\n.rva divide_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int divide_seh(EXCEPTION_RECORD *record, void *frame, CONTEXT *context,
                                               DISPATCHER_CONTEXT *dc) {
    if (!(record->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++received;
        if (record->ExceptionCode != code || record->NumberParameters || record->ExceptionFlags ||
            !record->ExceptionAddress || !context->Rip)
            bad = 1;
    }
    return seh(record, frame, context, dc);
}

static int check_dll(const wchar_t *dll, int count) {
    HMODULE h = LoadLibraryW(dll);
    CHECK(h);
    const char *exports[] = {"div", "ldiv", "lldiv", "imaxdiv"};
    for (int i = 0; i < count; ++i) {
        divide_entry = GetProcAddress(h, exports[i]);
        CHECK(divide_entry);
        if (i < 2) {
            Divide32 f = (void *)divide_entry;
            Pair32 a = f(17, -5);
            Pair32 b = f(INT32_MIN, 1);
            CHECK(a.q == -3 && a.r == 2 && b.q == INT32_MIN && !b.r);
        } else {
            Divide64 f = (void *)divide_entry;
            Pair64 a = f(-17, 5);
            Pair64 b = f(INT64_MIN, 1);
            CHECK(a.q == -3 && a.r == -2 && b.q == INT64_MIN && !b.r);
        }
        for (int overflow = 0; overflow < 2; ++overflow) {
            code = overflow ? EXCEPTION_INT_OVERFLOW : EXCEPTION_INT_DIVIDE_BY_ZERO;
            received = bad = 0;
            unsigned char output[18];
            memset(output, 0xc5, sizeof(output));
            int caught;
            if (i < 2) {
                uintptr_t a = UINT64_C(0xfaceface00000000) | (overflow ? 0x80000000U : 19U);
                uintptr_t b = UINT64_C(0xbeadbead00000000) | (overflow ? UINT32_MAX : 0U);
                caught = divide_under_seh(a, b, UINT64_MAX);
            } else {
                caught = divide_under_seh((uintptr_t)(output + 1), overflow ? (uintptr_t)INT64_MIN : 19,
                                          overflow ? UINT64_MAX : 0);
            }
            if (!caught || received != 1 || bad)
                fprintf(stderr, "divide fault %s, overflow=%d, received=%d, bad=%d\n", exports[i], overflow,
                        received, bad);
            CHECK(caught && received == 1 && !bad);
            for (unsigned j = 0; j < sizeof(output); ++j)
                CHECK(output[j] == 0xc5);
        }
    }
    CHECK(FreeLibrary(h));
    return 0;
}

int main(void) {
    HMODULE vc = LoadLibraryW(L"vcruntime140.dll");
    CHECK(vc);
    seh = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(seh);
    CHECK(!check_dll(L"ucrtbase.dll", 4));
    CHECK(!check_dll(L"msvcr120.dll", 4));
    CHECK(!check_dll(L"msvcrt.dll", 2));
    CHECK(FreeLibrary(vc));
    puts("PASS ucrt_divide");
    return 0;
}
