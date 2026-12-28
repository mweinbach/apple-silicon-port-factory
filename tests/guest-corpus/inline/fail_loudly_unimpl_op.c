
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>

static __attribute__((noinline)) void run_rdpkru(void) {
    /* 0F 01 EE = rdpkru (unimplemented in x86-runtime generic interpreter). */
    __asm__ __volatile__(".byte 0x0f, 0x01, 0xee" : : "c"(0) : "eax", "edx");
}

int main(void) {
    run_rdpkru();
    printf("SURVIVED_UNIMPL_OP\n");
    fflush(stdout);
    return 0;
}
