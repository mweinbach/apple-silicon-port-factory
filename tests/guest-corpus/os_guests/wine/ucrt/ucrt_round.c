#undef _WIN32_WINNT
#include "check.h"
#include <xmmintrin.h>

#define BIND(ret, variable, symbol, args)                              \
    ret(__cdecl *variable) args = (void *)GetProcAddress(crt, symbol); \
    CHECK(variable != NULL)

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    BIND(double, nearby, "nearbyint", (double));
    BIND(float, nearbyf, "nearbyintf", (float));
    BIND(double, rounded, "rint", (double));
    BIND(float, roundedf, "rintf", (float));
    BIND(long, as_long, "lrint", (double));
    BIND(long, as_longf, "lrintf", (float));
    BIND(long long, as_i64, "llrint", (double));
    BIND(long long, as_i64f, "llrintf", (float));
    BIND(int, set_rounding, "fesetround", (int));
    BIND(void, set_control, "_set_controlfp", (unsigned int, unsigned int));
    BIND(int, test_flags, "fetestexcept", (int));
    BIND(int, clear_flags, "feclearexcept", (int));

    unsigned saved = _mm_getcsr();
    /* Change MXCSR in guest instructions directly, so stale TLS cannot
     * accidentally satisfy the tests. Underflow is already pending. */
    _mm_setcsr(0x3f90u);
    CHECK(nearby(-3.25) == -4.0);
    CHECK(nearbyf(3.25f) == 3.0f);
    CHECK((_mm_getcsr() & 0xffffu) == 0x3f90u && test_flags(31) == 2);
    CHECK(rounded(-3.25) == -4.0 && rounded(3.25) == 3.0);
    CHECK((_mm_getcsr() & 0xffffu) == 0x3fb0u && test_flags(31) == 3);
    CHECK(!clear_flags(31));
    CHECK(roundedf(-2.5f) == -3.0f && test_flags(31) == 1);

    set_control(0x200u, 0x300u);
    CHECK(nearby(3.25) == 4.0 && nearbyf(-3.25f) == -3.0f);
    CHECK(test_flags(31) == 0);
    CHECK(as_long(3.25) == 4 && as_longf(-3.25f) == -3);
    CHECK(test_flags(31) == 1 && !clear_flags(31));
    CHECK(as_i64(4294967296.25) == 4294967297LL);
    CHECK(as_i64f(-7.75f) == -7 && test_flags(31) == 1);
    CHECK(!set_rounding(0x300));
    CHECK(roundedf(-7.75f) == -7.0f && as_i64(7.75) == 7);
    CHECK(!set_rounding(0));
    CHECK(rounded(2.5) == 2.0 && roundedf(3.5f) == 4.0f);
    CHECK(as_longf(-4.5f) == -4 && as_i64f(-3.5f) == -4);
    CHECK(!clear_flags(31));
    CHECK(as_long(-2147483648.0) == (-2147483647L - 1L));
    CHECK(as_i64(-9223372036854775808.0) == (-9223372036854775807LL - 1LL));
    CHECK(test_flags(31) == 0);
    CHECK(as_long(2147483648.0) == 0 && test_flags(31) == 16);
    CHECK(!clear_flags(31));
    CHECK(as_i64(9223372036854775808.0) == 0 && test_flags(31) == 16);
    _mm_setcsr(saved);
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_round");
    return 0;
}
