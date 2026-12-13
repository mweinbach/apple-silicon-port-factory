// Freestanding Win64. The compiler emits the FH3 cleanup maps for cpp_frame
// and child. The assembly fast jump crosses no automatic C++ destructors.
using U64 = unsigned long long;
using DWORD = unsigned long;
extern "C" {
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) unsigned char __uncaught_exception();
__declspec(dllimport) void **__current_exception();
void *selected_save, *selected_jump;
int save_frame(void *, void *) __attribute__((returns_twice));
__declspec(noreturn) void restore_frame(void *, int);
int raw_jump();
alignas(16) unsigned char raw_buffer[258];
alignas(16) U64 raw_xmm6[2];
U64 raw_sp, raw_landing, raw_rbx, raw_r12, raw_result_sp;
DWORD raw_mxcsr, restored_mxcsr, other_mxcsr;
}
template <unsigned N> static void say(const char (&s)[N]) {
    DWORD length = 0;
    if (!WriteFile(GetStdHandle((DWORD)-11), s, N - 1, &length, nullptr) || length != N - 1)
        ExitProcess(250);
}
#define VERIFY(x)                  \
    do {                           \
        if (!(x)) {                \
            say("FAIL: " #x "\n"); \
            ExitProcess(__LINE__); \
        }                          \
    } while (0)
__asm__(
    ".text\n.p2align 4\n.globl save_frame\nsave_frame:\n jmpq *selected_save(%rip)\n"
    ".p2align 4\n.globl restore_frame\nrestore_frame:\n jmpq *selected_jump(%rip)\n"
    ".p2align 4\n.globl raw_jump\n.seh_proc raw_jump\nraw_jump:\n"
    " pushq %rbx\n.seh_pushreg %rbx\n pushq %r12\n.seh_pushreg %r12\n"
    " subq $56,%rsp\n.seh_stackalloc 56\n"
    " movaps %xmm6,32(%rsp)\n.seh_savexmm %xmm6,32\n.seh_endprologue\n"
    " movabsq $0x8877665544332211,%rbx\n movabsq $0x123456789abcdef0,%r12\n"
    " movq %rbx,%xmm6\n punpcklqdq %xmm6,%xmm6\n"
    " movq %rsp,raw_sp(%rip)\n leaq after_save(%rip),%rax\n movq %rax,raw_landing(%rip)\n"
    " stmxcsr raw_mxcsr(%rip)\n movl raw_mxcsr(%rip),%eax\n xorl $0x2000,%eax\n movl %eax,other_mxcsr(%rip)\n"
    " leaq raw_buffer+1(%rip),%rcx\n xorl %edx,%edx\n callq save_frame\n"
    "after_save:\n testl %eax,%eax\n jne landed\n"
    " xorl %ebx,%ebx\n xorl %r12d,%r12d\n pxor %xmm6,%xmm6\n ldmxcsr other_mxcsr(%rip)\n"
    " leaq raw_buffer+1(%rip),%rcx\n xorl %edx,%edx\n callq restore_frame\n ud2\n"
    "landed:\n movq %rbx,raw_rbx(%rip)\n movq %r12,raw_r12(%rip)\n movq %rsp,raw_result_sp(%rip)\n"
    " movaps %xmm6,raw_xmm6(%rip)\n stmxcsr restored_mxcsr(%rip)\n ldmxcsr raw_mxcsr(%rip)\n"
    " movaps 32(%rsp),%xmm6\n addq $56,%rsp\n popq %r12\n popq %rbx\n retq\n.seh_endproc\n");
static U64 slot(unsigned index) {
    U64 v = 0;
    __builtin_memcpy(&v, raw_buffer + 1 + index * 8, 8);
    return v;
}
static void direct() {
    raw_buffer[0] = raw_buffer[257] = 0x78;
    VERIFY(raw_jump() == 1);
    VERIFY(raw_buffer[0] == 0x78 && raw_buffer[257] == 0x78);
    VERIFY(slot(0) == 0 && slot(2) == raw_sp && slot(10) == raw_landing && raw_sp == raw_result_sp);
    VERIFY(raw_rbx == 0x8877665544332211ULL && raw_r12 == 0x123456789abcdef0ULL);
    VERIFY(raw_xmm6[0] == raw_rbx && raw_xmm6[1] == raw_rbx);
    VERIFY(slot(1) == raw_rbx && slot(6) == raw_r12 && slot(12) == raw_rbx && slot(13) == raw_rbx);
    VERIFY(other_mxcsr != raw_mxcsr && restored_mxcsr == raw_mxcsr && DWORD(slot(11)) == raw_mxcsr);
}
static volatile int stage;
alignas(16) static U64 buffer[32];
struct Guard {
    int tag;
    ~Guard() noexcept {
        stage = 10 * stage + tag;
    }
};
static __declspec(noinline) void child(int value) {
    Guard inner{3};
    restore_frame(buffer, value);
}
static __declspec(noinline) void cpp_frame(int value) {
    Guard outer{1};
    void *sp;
    __asm__ volatile("movq %%rsp,%0" : "=r"(sp));
    const int result = save_frame(buffer, sp);
    if (!result) {
        VERIFY(buffer[0] == (U64)sp && buffer[2] == (U64)sp && buffer[10]);
        Guard target{2};
        child(value);
        VERIFY(false);
    }
    VERIFY(result == (value ? value : 1));
    VERIFY(stage == 32);
}
static void one(void *module, const char *name) {
    selected_save = GetProcAddress(module, name);
    selected_jump = GetProcAddress(module, "longjmp");
    VERIFY(selected_save && selected_jump);
    direct();
    for (int value : (int[3]){0, -711, 927}) {
        stage = 0;
        cpp_frame(value);
        VERIFY(stage == 321 && !__uncaught_exception() && !*__current_exception());
    }
}
extern "C" void entry() {
    const char *dlls[] = {"vcruntime140.dll", "ucrtbase.dll", "msvcrt.dll",   "msvcr80.dll",
                          "msvcr90.dll",      "msvcr100.dll", "msvcr110.dll", "msvcr120.dll"};
    for (unsigned i = 0; i < sizeof(dlls) / sizeof(*dlls); ++i) {
        void *module = LoadLibraryA(dlls[i]);
        VERIFY(module);
        one(module, i < 2 ? "__intrinsic_setjmp" : "_setjmp");
        if (i != 4)
            one(module, i < 2 ? "__intrinsic_setjmpex" : "_setjmpex");
    }
    say("VCRT_JUMPS: PASS ALL\n");
    ExitProcess(0);
}
