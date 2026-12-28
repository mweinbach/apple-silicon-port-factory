#undef _WIN32_WINNT
#include "check.h"

// MS x64 prologue call. RAX carries the byte count, RCX/RDX/R8/R9 and
// floating argument registers already contain their incoming arguments.
// Only R10/R11 and flags are scratch. Exercise a non-page-aligned probe.
extern void probe(void *entry, UINT64 *values);
__asm__(".text\n.p2align 4\n.globl probe\n.seh_proc probe\nprobe:\n"
        "pushq %rbx\n.seh_pushreg %rbx\n"
        "subq $48,%rsp\n.seh_stackalloc 48\n.seh_endprologue\n"
        "movq %rdx,%rbx\nmovq %rcx,32(%rsp)\nmovq %rsp,0(%rbx)\n"
        "movq $0x3043,%rax\n"
        "movabsq $0x123456789abcdef0,%rcx\nmovq %rcx,%xmm0\n"
        "movabsq $0x7654321076543210,%rdx\nmovq %rdx,%xmm1\n"
        "movabsq $0x5000000050000001,%r8\nmovq %r8,%xmm2\n"
        "movabsq $0x6000000060000002,%r9\nmovq %r9,%xmm3\n"
        "call *32(%rsp)\n"
        "movq %rsp,8(%rbx)\nmovq %rax,16(%rbx)\n"
        "movq %rcx,24(%rbx)\nmovq %rdx,32(%rbx)\n"
        "movq %r8,40(%rbx)\nmovq %r9,48(%rbx)\n"
        "movq %xmm0,56(%rbx)\nmovq %xmm1,64(%rbx)\n"
        "movq %xmm2,72(%rbx)\nmovq %xmm3,80(%rbx)\n"
        "addq $48,%rsp\npopq %rbx\nret\n.seh_endproc\n");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    void *entry = (void *)GetProcAddress(nt,"__chkstk");
    CHECK(entry);
    UINT64 words[11] = {0};
    probe(entry, words);
    CHECK(words[0] && words[0] == words[1]);
    CHECK(words[2] == 0x3043);
    CHECK(words[3] == 0x123456789abcdef0ULL);
    CHECK(words[4] == 0x7654321076543210ULL);
    CHECK(words[5] == 0x5000000050000001ULL);
    CHECK(words[6] == 0x6000000060000002ULL);
    CHECK(!memcmp(words + 3, words + 7, 32));
    puts("PASS nt_chkstk");
    return 0;
}
