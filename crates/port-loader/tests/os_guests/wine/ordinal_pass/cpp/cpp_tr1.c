// Inspect MSVC ThrowInfo, catch-by-value copies and virtual what() methods.
#undef _WIN32_WINNT
#include "check.h"
#define RUNTIME ".?AVruntime_error@std@@"
#define LOGIC ".?AVlogic_error@std@@"
#define EXCEPTION ".?AVexception@std@@"
#define SYSTEM ".?AVsystem_error@std@@"
#define INTERMEDIATE ".?AV_System_error@std@@"
#define REGEX ".?AVregex_error@tr1@std@@"
#define FUNC ".?AVbad_function_call@tr1@std@@"
#define CPP "?_Throw_Cpp_error@std@@YAXH@Z"
#define BAD "?_Xbad@tr1@std@@YAXW4error_type@regex_constants@12@@Z"
#define MSG "message longer than a short string"
struct Case {
    const char *dll, *name, *type, *base, *what;
    DWORD bytes;
    uintptr_t arg;
    int code;
};
#define OVERFLOW(D) {D,"?_Xoverflow_error@std@@YAXPEBD@Z",".?AVoverflow_error@std@@",RUNTIME,MSG,24,(uintptr_t)MSG,-1}
#define THREADS(D) OVERFLOW(D), \
    {D,"?_Throw_lock_error@threads@stdext@@YAXXZ",".?AVlock_error@threads@stdext@@",RUNTIME,"lock error",24,0,-1}, \
    {D,"?_Throw_resource_error@threads@stdext@@YAXXZ",".?AVthread_resource_error@threads@stdext@@",RUNTIME,"thread resource error",24,0,-1}
static const struct Case cases[] = {
    {"msvcp90.dll", BAD,REGEX,RUNTIME,"regular expression error",72,13,13},
    {"msvcp100.dll",BAD,REGEX,RUNTIME,"regular expression error",32,9,9},
    {"msvcp90.dll","?_Xfunc@tr1@std@@YAXXZ",FUNC,NULL,"bad function call",24,0,-1},
    {"msvcp100.dll","?_Xfunc@tr1@std@@YAXXZ",FUNC,NULL,"bad function call",24,0,-1},
    {"msvcp90.dll","?_Xweak@tr1@std@@YAXXZ",".?AVbad_weak_ptr@tr1@std@@",NULL,"tr1::bad_weak_ptr",24,0,-1},
    {"msvcp90.dll","?_Xinvalid@tr1@std@@YAXPEBD@Z",".?AVinvalid_argument@std@@",LOGIC,MSG,64,(uintptr_t)MSG,-1},
    {"msvcp90.dll","?_Xoutrange@tr1@std@@YAXXZ",".?AVout_of_range@std@@",LOGIC,"invalid array<T> subscript",64,0,-1},
    OVERFLOW("msvcp100.dll"),
    THREADS("msvcp110.dll"),
    THREADS("msvcp120.dll"),
    THREADS("msvcp120_app.dll"),
    {"msvcp110.dll", CPP, SYSTEM,RUNTIME,"resource deadlock would occur",40,5,36},
    {"msvcp120.dll", CPP, SYSTEM,INTERMEDIATE,"no such process: no such process",40,2,3},
    {"msvcp120_app.dll", CPP, SYSTEM,INTERMEDIATE,"invalid argument: invalid argument",40,1,22}
};
static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile int checked;
static const struct Case *volatile active;
static BYTE copy[74];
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
    if (!obj || !info || !image || !info[1] || !info[3]) return 0;
    const DWORD *list = (const void *)(image + info[3]);
    DWORD count = !active->base ? 2 : !strcmp(active->base, INTERMEDIATE) ? 4 : 3;
    if (list[0] != count) return 0;
    for (DWORD i = 0; i != count; ++i) {
        const DWORD *type = (const void *)(image + list[i+1]);
        const char *expected = !i ? active->type : i + 1 == count ? EXCEPTION : i == 1 ? active->base : RUNTIME;
        if (!type[1] || !type[6] || strcmp((const char *)(image + type[1] + 16), expected)) return 0;
        DWORD bytes = !i ? active->bytes : !strcmp(expected, INTERMEDIATE) ? 40 : i+1 != count && active->bytes >= 64 ? 64 : 24;
        if (type[5] != bytes) return 0;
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
    HMODULE crt = LoadLibraryA("vcruntime140.dll");
    CHECK(crt);
    c_handler = (void *)GetProcAddress(crt, "__C_specific_handler");
    CHECK(c_handler);
    for (unsigned i = 0; i < sizeof cases / sizeof *cases; ++i) {
        active = cases + i;
        HMODULE dll = LoadLibraryA(active->dll);
        CHECK(dll);
        raise_func = GetProcAddress(dll, active->name);
        CHECK(raise_func);
        memset(copy, 0x9e, sizeof copy);
        checked = 0;
        CHECK(invoke_raise((void *)active->arg) && checked);
        void **table;
        memcpy(&table, copy + 1, 8);
        CHECK(table);
        const char *(*what)(void *) = (void *)table[1];
        void *(*destroy)(void *, unsigned) = (void *)table[0];
        CHECK(what && !strcmp(what(copy + 1), active->what));
        if (active->code >= 0) {
            int code;
            memcpy(&code, copy + 1 + (active->bytes == 72 ? 64 : 24), sizeof code);
            CHECK(code == active->code);
        }
        CHECK(destroy && destroy(copy + 1, 0) == copy + 1);
        CHECK(copy[0] == 0x9e && copy[active->bytes + 1] == 0x9e);
    }
    puts("PASS cpp_tr1");
    return 0;
}
