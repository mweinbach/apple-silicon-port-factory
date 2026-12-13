#undef _WIN32_WINNT
#include "check.h"
#include <math.h>
#include <stddef.h>

_Static_assert(sizeof(struct _exception) == 40, "x64 _exception");
_Static_assert(offsetof(struct _exception, retval) == 32, "x64 _exception.retval");
typedef int(__cdecl *math_handler)(struct _exception *);
static void(__cdecl *set_handler)(math_handler);
static volatile LONG calls;
static volatile LONG matched;

/* An integer-returning callback is free to clobber XMM0. This must never
 * override the double in the CRT record returned by the enclosing _yn. */
static inline void clobber_xmm0(void) {
#if defined(__x86_64__) && defined(__GNUC__)
    const double sentinel = -777.875;
    __asm__ volatile("movsd %0, %%xmm0" : : "m"(sentinel) : "xmm0");
#endif
}

static int __cdecl decline(struct _exception *record) {
    ++calls;
    if (record->type == _SING && !strcmp(record->name, "_y1") && record->arg1 == 0.0 && record->arg2 == 0.0 &&
        record->retval < -1e300)
        ++matched;
    record->retval = -13.5;
    set_handler(NULL);
    clobber_xmm0();
    return 0;
}

static int __cdecl replace(struct _exception *record) {
    ++calls;
    if (record->type == _DOMAIN && !strcmp(record->name, "_yn") && record->arg1 == 7.0 &&
        record->arg2 == -3.25 && record->retval > 1e300)
        ++matched;
    record->retval = 19.125;
    set_handler(decline);
    clobber_xmm0();
    return 1;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    set_handler = (void *)GetProcAddress(crt, "__setusermatherr");
    double(__cdecl * yn_call)(int, double) = (void *)GetProcAddress(crt, "_yn");
    double(__cdecl * y1_call)(double) = (void *)GetProcAddress(crt, "_y1");
    double(__cdecl * j0_call)(double) = (void *)GetProcAddress(crt, "_j0");
    int *(__cdecl * get_errno)(void) = (void *)GetProcAddress(crt, "_errno");
    int(__cdecl * test_flags)(int) = (void *)GetProcAddress(crt, "fetestexcept");
    int(__cdecl * clear_flags)(int) = (void *)GetProcAddress(crt, "feclearexcept");
    CHECK(set_handler && yn_call && y1_call && j0_call && get_errno && test_flags && clear_flags);
    int *error = get_errno();
    CHECK(error && !clear_flags(31));
    *error = 72;
    set_handler(replace);
    CHECK(j0_call(0.0) == 1.0 && calls == 0);
    double changed = yn_call(7, -3.25);
    if (changed != 19.125 || calls != 1 || matched != 1 || *error != 72) {
        uint64_t bits;
        memcpy(&bits, &changed, sizeof(bits));
        printf("yn=%08x%08x calls=%ld matched=%ld errno=%d flags=%d\n", (unsigned)(bits >> 32),
               (unsigned)bits, calls, matched, *error, test_flags(31));
    }
    CHECK(changed == 19.125);
    CHECK(calls == 1 && matched == 1 && *error == 72 && (test_flags(31) & 16));
    CHECK(y1_call(-0.0) == -13.5);
    CHECK(calls == 2 && matched == 2 && *error == 34 && (test_flags(31) & 8));
    CHECK(y1_call(-1.0) > 1e300 && *error == 33 && calls == 2);
    CHECK(!clear_flags(31));
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_matherr");
    return 0;
}
