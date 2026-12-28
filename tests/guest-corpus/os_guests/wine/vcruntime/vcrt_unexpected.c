#undef _WIN32_WINNT
#include "check.h"

/* Wine 12.0-rc2 dlls/msvcrt/cpp.c, unexpected and terminate.
 * Both a returning unexpected handler and an absent handler must reach
 * the currently installed terminate callback. Calling the second path
 * inside the first callback also checks TLS re-entry and restoration. */
typedef void (*handler)(void);
typedef handler (*setter)(handler);
static setter set_unexpected, set_terminate;
static handler (*get_unexpected)(void), (*get_terminate)(void);
static handler unexpected_vc, unexpected_uc;
static volatile int stage;
#define REQUIRE(expr)              \
    do {                           \
        if (!(expr))               \
            ExitProcess(__LINE__); \
    } while (0)
static void returning_handler(void) {
    REQUIRE(stage == 1 && get_unexpected() == returning_handler);
    stage = 2;
}
static void final_handler(void) {
    REQUIRE(stage == 3 && !get_unexpected() && get_terminate() == final_handler);
    puts("PASS vcrt_unexpected");
    fflush(stdout);
    ExitProcess(0);
}
static void first_terminate(void) {
    REQUIRE(stage == 2 && get_unexpected() == returning_handler && get_terminate() == first_terminate);
    REQUIRE(set_unexpected(NULL) == returning_handler && !get_unexpected());
    REQUIRE(set_terminate(final_handler) == first_terminate);
    stage = 3;
    unexpected_uc();
    ExitProcess(97);
}
int main(void) {
    HMODULE vc = LoadLibraryA("vcruntime140.dll"), uc = LoadLibraryA("ucrtbase.dll");
    CHECK(vc && uc);
    get_unexpected = (void *)GetProcAddress(vc, "_get_unexpected");
    set_unexpected = (void *)GetProcAddress(uc, "set_unexpected");
    unexpected_vc = (void *)GetProcAddress(vc, "unexpected");
    unexpected_uc = (void *)GetProcAddress(uc, "unexpected");
    set_terminate = (void *)GetProcAddress(uc, "set_terminate");
    get_terminate = (void *)GetProcAddress(uc, "_get_terminate");
    CHECK(get_unexpected && set_unexpected && unexpected_vc && unexpected_uc && set_terminate &&
          get_terminate);
    set_terminate(first_terminate);
    set_unexpected(returning_handler);
    CHECK(get_unexpected() == returning_handler && get_terminate() == first_terminate);
    stage = 1;
    unexpected_vc();
    return 98;
}
