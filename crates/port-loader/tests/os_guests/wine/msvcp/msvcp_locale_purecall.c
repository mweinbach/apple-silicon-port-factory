// Each invocation tests one deliberately pure virtual call. Success is
// possible only through the installed handler after all layout checks.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#ifndef FACET_PROVIDER
#define FACET_PROVIDER 140
#endif
#ifndef FACET_SLOT
#define FACET_SLOT 1
#endif
#if FACET_PROVIDER == 110
#define CPP_DLL "msvcp110.dll"
#define CRT_DLL "msvcr110.dll"
#elif FACET_PROVIDER == 120
#define CPP_DLL "msvcp120.dll"
#define CRT_DLL "msvcr120.dll"
#elif FACET_PROVIDER == 140
#define CPP_DLL "msvcp140.dll"
#define CRT_DLL "vcruntime140.dll"
#elif FACET_PROVIDER == 141
#define CPP_DLL "msvcp_win.dll"
#define CRT_DLL "vcruntime140.dll"
#else
#error Unsupported FACET_PROVIDER
#endif
#if FACET_SLOT != 1 && FACET_SLOT != 2
#error Unsupported FACET_SLOT
#endif

#define RESOLVE(lib, ret, var, symbol, ...)                              \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(lib, symbol); \
    CHECK(var != NULL)
typedef void(__cdecl *handler_t)(void);
static volatile LONG armed;

static void __cdecl expected_purecall(void) {
    if (armed != FACET_SLOT)
        ExitProcess(91);
    puts("PASS msvcp_locale_purecall");
    fflush(stdout);
    ExitProcess(0);
}

int main(void) {
    HMODULE cpp = LoadLibraryA(CPP_DLL), crt = LoadLibraryA(CRT_DLL);
    CHECK(cpp && crt);
    RESOLVE(cpp, void *, construct, "??0_Facet_base@std@@QEAA@XZ", void *);
    RESOLVE(cpp, void *, copy, "??0_Facet_base@std@@QEAA@AEBV01@@Z", void *, const void *);
    RESOLVE(cpp, void *, assign, "??4_Facet_base@std@@QEAAAEAV01@AEBV01@@Z", void *, const void *);
    RESOLVE(cpp, void, destroy, "??1_Facet_base@std@@UEAA@XZ", void *);
    RESOLVE(crt, handler_t, install, "_set_purecall_handler", handler_t);
    void **base = (void **)GetProcAddress(cpp, "??_7_Facet_base@std@@6B@");
    void **derived = (void **)GetProcAddress(cpp, "??_7facet@locale@std@@6B@");
    CHECK(base && derived && base != derived && base[0] && base[1] && base[2]);
    unsigned char a[18], b[18];
    memset(a, 0xa5, sizeof(a));
    memset(b, 0x5a, sizeof(b));
    CHECK(construct(a + 1) == a + 1 && !memcmp(a + 1, &base, sizeof(base)));
    memcpy(a + 1, &derived, sizeof(derived));
    CHECK(copy(b + 1, a + 1) == b + 1 && !memcmp(b + 1, &base, sizeof(base)));
    CHECK(assign(a + 1, b + 1) == a + 1 && !memcmp(a + 1, &derived, sizeof(derived)));
    destroy(a + 1);
    CHECK(a[0] == 0xa5 && b[0] == 0x5a);
    for (size_t i = 9; i < sizeof(a); ++i)
        CHECK(a[i] == 0xa5 && b[i] == 0x5a);
    handler_t previous = install(expected_purecall);
    CHECK(install(expected_purecall) == expected_purecall);
    armed = FACET_SLOT;
#if FACET_SLOT == 1
    void(WINAPI * incref)(void *) = base[1];
    incref(b + 1);
#else
    void *(WINAPI * decref)(void *) = base[2];
    (void)decref(b + 1);
#endif
    armed = 0;
    install(previous);
    return 92;
}
