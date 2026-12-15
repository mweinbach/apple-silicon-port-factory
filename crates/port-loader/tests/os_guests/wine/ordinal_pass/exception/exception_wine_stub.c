#undef _WIN32_WINNT
#include "check.h"

/* Wine 12.0-rc2 winebuild/output_stubs emits a name for -noname and a
 * numeric parameter for "stub @". Use a real x64 SEH scope around a raw
 * indirect call so an unknown prototype is never needed. A normal return
 * yields zero. Only the __except landing can yield one. */
static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile unsigned seen;
static volatile ULONG_PTR module_arg, target_arg, pc, rip;
static volatile DWORD code, flags, count;
static EXCEPTION_RECORD *volatile previous;
FARPROC selected_stub;
extern int invoke_stub(void *);
__asm__(".text\n.p2align 4\n.globl invoke_stub\n.seh_proc invoke_stub\n"
        "invoke_stub:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_stub,@except,@unwind\n.seh_endprologue\n"
        "stub_begin:\n callq *selected_stub(%rip)\n nop\n"
        "stub_end:\n xorl %eax,%eax\n jmp stub_return\n"
        "stub_caught:\n movl $1,%eax\n"
        "stub_return:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva stub_begin,stub_end\n.long 1\n.rva stub_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int inspect_stub(EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx,
                                                 DISPATCHER_CONTEXT *dc) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++seen;
        code = rec->ExceptionCode;
        flags = rec->ExceptionFlags;
        count = rec->NumberParameters;
        previous = rec->ExceptionRecord;
        pc = (ULONG_PTR)rec->ExceptionAddress;
        rip = ctx->Rip;
        module_arg = rec->ExceptionInformation[0];
        target_arg = rec->ExceptionInformation[1];
    }
    return c_handler(rec, frame, ctx, dc);
}

static int probe(FARPROC slot, const char *module, const char *target, BOOL syscall) {
    volatile DWORD sentinel = 0xa5b6c7d8u;
    unsigned before = seen;
    selected_stub = slot;
    CHECK(slot && invoke_stub((void *)&sentinel) == 1);
    CHECK(sentinel == 0xa5b6c7d8u && seen == before + 1);
    CHECK(code == 0x80000100u && flags == EXCEPTION_NONCONTINUABLE && !previous);
    CHECK(count == 2 && pc && pc == (syscall ? rip : (ULONG_PTR)slot));
    /* Read the payload after the unwind as a lifetime check. */
    CHECK(!IS_INTRESOURCE(module_arg) && !strcmp((const char *)module_arg, module));
    if (IS_INTRESOURCE(target)) {
        CHECK(target_arg == (ULONG_PTR)target);
    } else {
        CHECK(!IS_INTRESOURCE(target_arg) && !strcmp((const char *)target_arg, target));
    }
    return 0;
}

#ifdef CHECK_ALL_WINE_STUBS
struct expected_stub {
    const char *dll, *key, *module, *target;
    WORD ordinal;
    BOOL syscall;
};
static const struct expected_stub expected[] = {
#include "wine-stubs.h"
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE vc = LoadLibraryA("vcruntime140.dll");
    CHECK(vc && is_port_builtin(vc));
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(c_handler);
    HMODULE dll = NULL;
    const char *last = NULL;
    unsigned total = sizeof(expected) / sizeof(*expected);
    for (unsigned i = 0; i < total; ++i) {
        const struct expected_stub *s = expected + i;
        if (!last || strcmp(last, s->dll)) {
            last = s->dll;
            dll = LoadLibraryA(last);
            CHECK(dll && is_port_builtin(dll));
        }
        FARPROC address = GetProcAddress(dll, s->key ? s->key : MAKEINTRESOURCEA(s->ordinal));
        if (!address || (s->ordinal && address != GetProcAddress(dll, MAKEINTRESOURCEA(s->ordinal)))
                || probe(address, s->module, s->target, s->syscall)) {
            printf("FAIL: %s!%s (ordinal %u)\n", s->dll, s->key ? s->key : "-", s->ordinal);
            return 1;
        }
    }
    CHECK(seen == total);
    printf("PASS wine_stub_exceptions %u\n", total);
    return 0;
}
#else
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE vc = LoadLibraryA("vcruntime140.dll"), gdi = LoadLibraryA("gdi32.dll");
    HMODULE doc = LoadLibraryA("shdocvw.dll"), u = LoadLibraryA("win32u.dll");
    HMODULE nt = LoadLibraryA("ntdll.dll");
    CHECK(vc && gdi && doc && u && nt);
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(c_handler);
    const char *name = "DwmCreatedBitmapRemotingOutput";
    FARPROC named = GetProcAddress(gdi, name);
    FARPROC anonymous = GetProcAddress(gdi, MAKEINTRESOURCEA(1000));
    FARPROC hidden = GetProcAddress(doc, MAKEINTRESOURCEA(102));
    CHECK(named && named == GetProcAddress(gdi, MAKEINTRESOURCEA(1014)));
    CHECK(anonymous && hidden && named != anonymous && anonymous != hidden);
    CHECK(!GetProcAddress(gdi, "#1000") && !GetProcAddress(doc, "#102"));
    CHECK(!GetProcAddress(doc, "CreateShortcutInDirA"));
    CHECK(!probe(named, "gdi32.dll", name, FALSE));
    CHECK(!probe(anonymous, "gdi32.dll", MAKEINTRESOURCEA(1000), FALSE));
    CHECK(!probe(hidden, "shdocvw.dll", "CreateShortcutInDirA", FALSE));
    /* The two Wine syscall dispatchers use extensionless module strings
     * and the instruction pointer in the original context. */
    CHECK(!probe(GetProcAddress(u, "NtDCompositionGetChannels"), "win32u", "NtDCompositionGetChannels", TRUE));
    CHECK(!probe(GetProcAddress(nt, "NtMapUserPhysicalPagesScatter"), "ntdll", "NtMapUserPhysicalPagesScatter", TRUE));
    CHECK(!probe(named, "gdi32.dll", name, FALSE));
    puts("PASS exception_wine_stub");
    return 0;
}
#endif
