// Raise through the actual VC6 entry point. The SEH filter verifies that
// the thrown object is a separate copy, including the decorated base types.
#undef _WIN32_WINNT
#include "check.h"
#define STRING "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); CHECK(F)
#define SMALL(T) { "??0" T "@std@@QEAA@PEBD@Z", "??1" T "@std@@UEAA@XZ", "?_Doraise@" T "@std@@MEBAXXZ", ".?AV" T "@std@@", NULL, 24 }
#define LARGE(T,B) { "??0" T "@std@@QEAA@AEBV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@1@@Z", "??1" T "@std@@UEAA@XZ", "?_Doraise@" T "@std@@MEBAXXZ", ".?AV" T "@std@@", B, 56 }
struct Case { const char *ctor, *dtor, *raise, *type, *base; DWORD size; };
static const struct Case cases[] = {
    SMALL("bad_alloc"), SMALL("bad_cast"), SMALL("bad_exception"), SMALL("bad_typeid"),
    LARGE("logic_error", NULL), LARGE("length_error", ".?AVlogic_error@std@@"),
    LARGE("domain_error", ".?AVlogic_error@std@@"), LARGE("out_of_range", ".?AVlogic_error@std@@"),
    LARGE("runtime_error", NULL), LARGE("overflow_error", ".?AVruntime_error@std@@"),
    LARGE("range_error", ".?AVruntime_error@std@@"), LARGE("underflow_error", ".?AVruntime_error@std@@")
};
static const char message[] = "retained message beyond short string storage";
static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile int checked;
static const struct Case *volatile active;
static BYTE *volatile owner;
static BYTE copy[58];
FARPROC raise_func;
extern int invoke_raise(void *);
__asm__(".text\n.p2align 4\n.globl invoke_raise\n.seh_proc invoke_raise\n"
        "invoke_raise:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_cpp,@except,@unwind\n.seh_endprologue\n"
        "raise_begin:\n callq *raise_func(%rip)\n nop\n"
        "raise_end:\n xorl %eax,%eax\n jmp raise_done\n"
        "caught_cpp:\n movl $1,%eax\n"
        "raise_done:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva raise_begin,raise_end\n.long 1\n.rva caught_cpp\n"
        ".text\n.seh_endproc\n");

static int verify(EXCEPTION_RECORD *rec) {
    if (rec->ExceptionCode != 0xe06d7363 || rec->NumberParameters != 4 ||
        rec->ExceptionInformation[0] != 0x19930520) return 0;
    void *obj = (void *)rec->ExceptionInformation[1];
    const DWORD *info = (void *)rec->ExceptionInformation[2];
    const BYTE *image = (void *)rec->ExceptionInformation[3];
    if (!obj || obj == owner || !info || !image || !info[1] || !info[3]) return 0;
    const DWORD *list = (const void *)(image + info[3]);
    DWORD count = active->base ? 3 : 2;
    if (list[0] != count) return 0;
    for (DWORD i = 0; i != count; ++i) {
        const DWORD *type = (const void *)(image + list[i+1]);
        const char *expect = !i ? active->type : i + 1 == count ? ".?AVexception@@" : active->base;
        if (!type[1] || !type[6] || strcmp((const char *)(image + type[1] + 16), expect)) return 0;
        if (type[5] != (i + 1 == count ? 24 : active->size)) return 0;
        if (!i) {
            void *(*clone)(void *, const void *) = (void *)(image + type[6]);
            if (clone(copy + 1, obj) != copy + 1) return 0;
        }
    }
    return 1;
}

__attribute__((used,noinline)) int inspect_cpp(EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dc) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) checked = verify(rec);
    return c_handler(rec, frame, ctx, dc);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryA("msvcp60.dll"), crt = LoadLibraryA("vcruntime140.dll");
    CHECK(dll && crt);
    c_handler = (void *)GetProcAddress(crt, "__C_specific_handler");
    CHECK(c_handler);
    BIND(void *, make, "??0" STRING "QEAA@PEBDAEBV?$allocator@D@1@@Z", void *, const char *, void *);
    BIND(void, drop, "??1" STRING "QEAA@XZ", void *);
    BYTE alloc = 0;
    for (unsigned i = 0; i < sizeof cases / sizeof *cases; ++i) {
        active = cases + i;
        BYTE bytes[58], string[34];
        memset(bytes, 0x9a, sizeof bytes);
        memset(copy, 0xbd, sizeof copy);
        owner = bytes + 1;
        checked = 0;
        BIND(void *, construct, active->ctor, void *, const void *);
        BIND(void, destroy, active->dtor, void *);
        raise_func = GetProcAddress(dll, active->raise);
        CHECK(raise_func);
        if (active->size == 24) {
            CHECK(construct(owner, message) == owner);
        } else {
            CHECK(make(string + 1, message, &alloc) == string + 1);
            CHECK(construct(owner, string + 1) == owner);
            drop(string + 1);
        }
        CHECK(invoke_raise(owner) && checked);
        destroy(owner);
        void **table;
        memcpy(&table, copy + 1, 8);
        CHECK(table);
        const char *(*what)(void *) = (void *)table[1];
        CHECK(what && !strcmp(what(copy + 1), message));
        destroy(copy + 1);
        CHECK(bytes[0] == 0x9a && bytes[active->size + 1] == 0x9a);
        CHECK(copy[0] == 0xbd && copy[active->size + 1] == 0xbd);
    }
    puts("PASS cpp_doraise");
    return 0;
}
