// The NLG debugger labels must preserve the incoming RAX across the bridge.
#undef _WIN32_WINNT
#include "check.h"

extern uint64_t invoke_label(FARPROC target, uint64_t seed);
__asm__(".text\n.p2align 4\n.globl invoke_label\n.seh_proc invoke_label\n"
        "invoke_label:\n subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"
        " movq %rdx,%rax\n callq *%rcx\n addq $40,%rsp\n retq\n.seh_endproc\n");

typedef void (__cdecl *single_fn)(void *);
typedef void (__cdecl *vec_fn)(void *, size_t, unsigned, single_fn);
typedef void (__cdecl *one_fn)(single_fn, void *);
typedef void (__cdecl *many_fn)(vec_fn, void *, size_t, unsigned, single_fn);
static void __cdecl increment(void *obj) { ++*(unsigned char *)obj; }
static void __cdecl vector(void *obj, size_t stride, unsigned count, single_fn dtor) {
    if (stride == 0x100000011ULL && count == 0xabcdef02) dtor(obj);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const wchar_t *runtime[] = {L"msvcr80.dll", L"msvcr110.dll", L"msvcr120.dll", L"ucrtbase.dll", L"vcruntime140.dll", L"vcruntime140_1.dll"};
    for (unsigned i = 0; i < sizeof(runtime) / sizeof(*runtime); ++i) {
        HMODULE mod = LoadLibraryW(runtime[i]);
        CHECK(mod);
        FARPROC dispatch = GetProcAddress(mod,"__NLG_Dispatch2");
        FARPROC ret = GetProcAddress(mod,"__NLG_Return2");
        CHECK(dispatch && ret);
        CHECK(invoke_label(dispatch, 0xfedcba9876543210ULL) == 0xfedcba9876543210ULL);
        CHECK(invoke_label(ret, 0x023456789abcdef0ULL) == 0x023456789abcdef0ULL);
    }
    const wchar_t *vc[] = {L"msvcr80.dll", L"msvcr90.dll", L"msvcr100.dll"};
    for (unsigned i = 0; i < 3; ++i) {
        HMODULE mod = LoadLibraryW(vc[i]);
        CHECK(mod);
        const char *single[] = {"__CxxCallUnwindDtor", "__CxxCallUnwindDelDtor", "__CxxCallUnwindStdDelDtor"};
        unsigned char object[3] = {0xab, 0, 0xcd};
        for (unsigned j = 0; j < 3; ++j) {
            one_fn one = (one_fn)(void *)GetProcAddress(mod, single[j]);
            CHECK(one);
            one(increment, object + 1);
            CHECK(object[1] == j + 1);
        }
        many_fn many = (many_fn)(void *)GetProcAddress(mod, "__CxxCallUnwindVecDtor");
        CHECK(many);
        many(vector, object + 1, 0x100000011ULL, 0xabcdef02, increment);
        CHECK(object[0] == 0xab && object[1] == 4 && object[2] == 0xcd);
    }
    HMODULE vcrt = LoadLibraryW(L"vcruntime140.dll");
    CHECK(vcrt);
    PEXCEPTION_ROUTINE noex = (PEXCEPTION_ROUTINE)(void *)GetProcAddress(vcrt, "__C_specific_handler_noexcept");
    CHECK(noex);
    EXCEPTION_RECORD rec = {0};
    CONTEXT ctx = {0};
    DISPATCHER_CONTEXT dc = {0};
    unsigned table[] = {0};
    dc.HandlerData = table;
    rec.ExceptionCode = 0xc0000005;
    CHECK(noex(&rec, &rec, &ctx, &dc) == ExceptionContinueSearch);
    rec.ExceptionCode = 0xe06d7363;
    rec.ExceptionFlags = EXCEPTION_UNWINDING;
    CHECK(noex(&rec, &rec, &ctx, &dc) == ExceptionContinueSearch);
    puts("PASS crt_unwind");
    return 0;
}
