#undef _WIN32_WINNT
#include "check.h"
#include <string.h>

typedef void (__cdecl *Trace)(const char *, ...);

int main(void) {
    HMODULE m = LoadLibraryW(L"mmdevapi.dll");
    CHECK(m);
    Trace trace = (Trace)(void *)GetProcAddress(m, MAKEINTRESOURCEA(13));
    CHECK(trace);
    BYTE *peb;
    memcpy(&peb, (BYTE *)NtCurrentTeb() + 0x60, sizeof(peb));
    volatile BYTE *debug = peb + 2;
    BYTE old = *debug;
    *debug = 0;
    CHECK(!IsDebuggerPresent());
    trace((const char *)1);
    *debug = 1;
    CHECK(IsDebuggerPresent());
    trace("audio403=%s/%S/%08x/%I64u %.2f\n", "left", L"right", 123u, 4294967297ULL, 1.25);
    trace("slots403=%d%d%d%d%d%d%d%d%d%d%d%d%d%d%d%d%d%s\n",
          0,1,2,3,4,5,6,7,8,9,0,1,2,3,4,5,6,"end");
    *debug = old;
    CHECK(FreeLibrary(m));
    puts("PASS zero_trace403");
    return 0;
}
