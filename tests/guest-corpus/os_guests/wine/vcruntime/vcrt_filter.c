#undef _WIN32_WINNT
#include "check.h"

typedef void (*action)(void);
static int *(*processing)(void);
static void terminated(void) {
    if (*processing())
        ExitProcess(1);
    puts("PASS vcrt_filter");
    fflush(stdout);
    ExitProcess(0);
}
int main(void) {
    HMODULE vc = LoadLibraryA("vcruntime140.dll"), uc = LoadLibraryA("ucrtbase.dll");
    CHECK(vc && uc);
    int (*filter)(EXCEPTION_POINTERS *) = (void *)GetProcAddress(vc, "__FrameUnwindFilter");
    action (*install)(action) = (void *)GetProcAddress(uc, "set_terminate");
    processing = (void *)GetProcAddress(vc, "__processing_throw");
    CHECK(filter && install && processing);
    EXCEPTION_RECORD rec = {0};
    EXCEPTION_POINTERS ep = {&rec, NULL};
    *processing() = 2;
    rec.ExceptionCode = 0xC0000005;
    CHECK(!filter(&ep) && *processing() == 2);
    rec.ExceptionCode = 0xE0434F4D;
    CHECK(!filter(&ep) && *processing() == 1);
    rec.ExceptionCode = 0xE0434352;
    CHECK(!filter(&ep) && !*processing());
    CHECK(!filter(&ep) && !*processing());
    *processing() = 3;
    rec.ExceptionCode = 0xE06D7363;
    install(terminated);
    filter(&ep);
    return 1; /* Must have exited through the installed callback. */
}
