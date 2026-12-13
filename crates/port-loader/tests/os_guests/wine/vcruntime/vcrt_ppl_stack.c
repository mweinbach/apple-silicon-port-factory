#define CAPTURE_MSVC_P 1
#undef _WIN32_WINNT
#include "check.h"

/* The desktop PPL helper wraps an extra RtlCaptureStackBackTrace call.
 * Model that frame explicitly, then compare the public entry with the
 * reference against exact return labels in three guest .pdata frames.
 * ABI reference: VC 14.16 crt/src/stl/ppltasks.cpp, CaptureCallstack.
 */
extern size_t outer(void **out, size_t skip, size_t count);
extern size_t reference(void **out, size_t skip, size_t count);
extern const char outer_return[], middle_return[], inner_return[];
FARPROC stack_api;
FARPROC rtl_capture;
DWORD sentinel;

#define BEGIN(name, space)                                                \
    ".text\n.p2align 4\n.globl " name "\n.seh_proc " name "\n" name ":\n" \
    " subq $" space ", %rsp\n.seh_stackalloc " space "\n.seh_endprologue\n"
#define END(space) " nop\n addq $" space ", %rsp\n retq\n.seh_endproc\n"
#define CALLER(name, callee, space) \
    BEGIN(name, space) " callq " callee "\n.globl " name "_return\n" name "_return:\n" END(space)
__asm__(CALLER("outer", "middle", "56") CALLER("middle", "inner", "72") BEGIN(
    "inner",
    "40") " leaq sentinel(%rip), %r9\n callq *stack_api(%rip)\n.globl inner_return\ninner_return:\n" END("40")
            BEGIN("reference",
                  "40") " leal 1(%rdx),%eax\n movl %r8d,%edx\n movq %rcx,%r8\n"
                        " movl %eax,%ecx\n xorl %r9d,%r9d\n callq *rtl_capture(%rip)\n movzwl %ax,%eax\n" END(
                            "40"));

static int run(FARPROC target, unsigned offset) {
    static const char *const expected[] = {inner_return, middle_return, outer_return};
    static const struct {
        size_t skip, count, n;
    } cases[] = {
        {0, 3, 3},
        {1, 2, 2},
        {2, 1, 1},
        {0, 0, 0},
        {4096, 2, 0},
        {UINT64_C(0x100000001), UINT64_C(0x100000001), 1},
        {UINT64_C(0x200000000), UINT64_C(0x100000000), 0},
    };
    unsigned char storage[8 * 6] __attribute__((aligned(16)));
    stack_api = target;
    for (unsigned i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        memset(storage, 0x5a, sizeof(storage));
        sentinel = 0x11223344;
        SetLastError(0x5adb);
        size_t got = outer((void **)(storage + offset), cases[i].skip, cases[i].count);
        CHECK(got == cases[i].n);
        CHECK(GetLastError() == 0x5adb && sentinel == 0x11223344);
        for (unsigned n = 0; n < got; n++) {
            void *p;
            memcpy(&p, storage + offset + 8 * n, sizeof(p));
            CHECK(p == expected[(DWORD)cases[i].skip + n]);
        }
        for (unsigned j = 0; j < sizeof storage; j++)
            CHECK((j >= offset && j < offset + 8 * got) || storage[j] == 0x5a);
    }
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleA("ntdll.dll");
    CHECK(nt);
    rtl_capture = GetProcAddress(nt, "RtlCaptureStackBackTrace");
    CHECK(rtl_capture);
    CHECK(!run((FARPROC)(void *)reference, 8));
#ifdef CAPTURE_REFERENCE_UNALIGNED
    CHECK(!run((FARPROC)(void *)reference, 1));
#endif
#ifdef CAPTURE_REFERENCE_ONLY
    puts("PASS vcrt_ppl_stack_reference");
#else
    static const char *const dlls[] = {
        "msvcr120.dll",
#ifdef CAPTURE_MSVC_P
        "msvcp140.dll",
        "msvcp_win.dll",
#endif
    };
    for (unsigned i = 0; i < sizeof dlls / sizeof dlls[0]; i++) {
        HMODULE dll = LoadLibraryA(dlls[i]);
        CHECK(dll);
        FARPROC fn = GetProcAddress(dll, "?CaptureCallstack@platform@details@Concurrency@@YA_KPEAPEAX_K1@Z");
        CHECK(fn && !run(fn, 8) && !run(fn, 1));
    }
    puts("PASS vcrt_ppl_stack");
#endif
    return 0;
}
