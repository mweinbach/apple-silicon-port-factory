// Test the bridge's own integer-return preservation convention as well as the
// Win64 float result across re-entry from an invalid-parameter handler.
#undef _WIN32_WINNT
#include "check.h"

typedef void(__cdecl *Handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Handler(__cdecl *SetHandler)(Handler);
typedef double(__cdecl *Parse)(const char *, char **);
static Parse nested;
static int *(__cdecl *error_slot)(void);
static volatile int hits, bad;

static void __cdecl on_error(const wchar_t *expression, const wchar_t *function, const wchar_t *file,
                             unsigned line, uintptr_t reserved) {
    if (expression || function || file || line || reserved || *error_slot() != 22)
        ++bad;
    ++hits;
    char *tail = NULL;
    if (nested("3.25e2!", &tail) != 325.0 || !tail || *tail != '!')
        ++bad;
    // Leave xmm0 different from both the caller's sentinel and the zero
    // result of parsing a null pointer. A stale nested value is observable.
    __asm__ volatile("movabsq $0x4056000000000000, %%rax; movq %%rax, %%xmm0" ::: "rax", "xmm0");
}

// Use one explicit Win64 frame for both conversion and common stdio. These
// invalid calls have zeroed pointer arguments and a nonzero base or count.
extern uint64_t checked_return(FARPROC, int *);
__asm__(".text\n.globl checked_return\nchecked_return:\n"
        "subq $56, %rsp\nmovq %rdx, 48(%rsp)\nmovq %rcx, %r11\n"
        "movabsq $0x4045000000000000, %rax\nmovq %rax, %xmm0\n"
        "xorl %ecx, %ecx\nxorl %edx, %edx\nmovl $10, %r8d\nxorl %r9d, %r9d\n"
        "movq $0, 32(%rsp)\nmovq $0, 40(%rsp)\ncallq *%r11\n"
        "movq 48(%rsp), %rdx\nmovl %eax, (%rdx)\nmovq %xmm0, %rax\naddq $56, %rsp\nretq\n");

int main(void) {
    HMODULE lib = LoadLibraryW(L"ucrtbase.dll");
    CHECK(lib && is_port_builtin(lib));
    SetHandler set = (void *)GetProcAddress(lib, "_set_thread_local_invalid_parameter_handler");
    error_slot = (void *)GetProcAddress(lib, "_errno");
    nested = (void *)GetProcAddress(lib, "strtod");
    CHECK(set && error_slot && nested);
    Handler saved = set(on_error);
    const char *names[] = {"strtol",
                           "_strtoui64",
                           "_o_strtol",
                           "__stdio_common_vsscanf",
                           "__stdio_common_vsprintf",
                           "_o___stdio_common_vsprintf"};
    int count = 0;
    for (unsigned i = 0; i < sizeof(names) / sizeof(names[0]); ++i) {
        FARPROC p = GetProcAddress(lib, names[i]);
        CHECK(p);
        *error_slot() = 0;
        int value = 77;
        CHECK(checked_return(p, &value) == UINT64_C(0x4045000000000000));
        CHECK(value == (i < 3 ? 0 : -1));
        ++count;
        CHECK(hits == count && !bad);
    }
    for (unsigned i = 0; i < 2; ++i) {
        Parse parse = (void *)GetProcAddress(lib, i ? "_o_strtod" : "strtod");
        char *end = (char *)(uintptr_t)1;
        CHECK(parse && parse(NULL, &end) == 0.0 && !end);
        ++count;
        CHECK(hits == count && !bad);
        CHECK(parse("5.5", &end) == 5.5 && !*end && hits == count);
    }
    CHECK(set(saved) == on_error);
    CHECK(FreeLibrary(lib));
    puts("PASS ucrt_callback_abi");
    return 0;
}
