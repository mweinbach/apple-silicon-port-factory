#undef _WIN32_WINNT
#include "check.h"

/* Use only wrappers named in Wine's ucrtbase.spec. A Windows long double
 * uses the binary64 ABI, unlike a MinGW compiler's extended long double. */
#define BIND(ret, var, sym, args)                              \
    ret(__cdecl *var) args = (void *)GetProcAddress(crt, sym); \
    CHECK(var != NULL)

#define PRIMITIVES(prefix, T)                                               \
    do {                                                                    \
        BIND(short, scale, "_o__" prefix "scale", (T *, long));             \
        BIND(short, truncate_at, "_o__" prefix "_int", (T *, short));       \
        BIND(T, eval, "_o__" prefix "poly", (T, const T *, int));           \
        BIND(T, logarithm, "_o__" prefix "log", (T, int));                  \
        BIND(T, quadrant_sine, "_o__" prefix "sin", (T, unsigned int));     \
        unsigned char raw[sizeof(T) + 2];                                   \
        memset(raw, 0xa5, sizeof(raw));                                     \
        T x = -23.5;                                                        \
        memcpy(raw + 1, &x, sizeof(x));                                     \
        CHECK(scale((void *)(raw + 1), -2) == -1);                          \
        memcpy(&x, raw + 1, sizeof(x));                                     \
        CHECK(x == -5.875);                                                 \
        CHECK(truncate_at((void *)(raw + 1), -1) == -1);                    \
        memcpy(&x, raw + 1, sizeof(x));                                     \
        CHECK(x == -5.5 && raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5); \
        const T table[] = {3, 4, 5};                                        \
        CHECK(eval(2, table, 2) == 31);                                     \
        CHECK(logarithm(100, 1) == 2);                                      \
        CHECK(quadrant_sine(0, 7) == -1);                                   \
    } while (0)

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt != NULL);
    BIND(int, get_env, "fegetenv", (uint32_t *));
    BIND(int, set_env, "fesetenv", (const uint32_t *));
    BIND(int, set_round, "fesetround", (int));
    BIND(int, test_flags, "fetestexcept", (int));
    BIND(short, unscale, "_o__dunscale", (short *, double *));
    BIND(short, lunscale, "_o__ldunscale", (short *, double *));
    BIND(short, fbuild, "_o__fdexp", (float *, float, long));
    BIND(short, lbuild, "_o__ldexp", (double *, double, long));
    BIND(double, exception, "_o__except1", (DWORD, DWORD, double, double, DWORD, void *));
    BIND(double, yn_call, "_o__yn", (int, double));
    BIND(double, y1_call, "_o__y1", (double));
    BIND(float, nearby, "_o_nearbyintf", (float));
    BIND(double, integer, "_o_rint", (double));
    BIND(long, round32, "_o_lrint", (double));
    BIND(long long, round64, "_o_llrint", (double));
    BIND(long long, round64f, "_o_llrintf", (float));
    CHECK(GetProcAddress(crt, "_o__o__dscale") == NULL);

    uint32_t initial[2], defaults[2] = {0};
    CHECK(!get_env(initial) && !set_env(defaults));
    PRIMITIVES("d", double);
    PRIMITIVES("fd", float);
    PRIMITIVES("ld", double);
    float f = 0.0f;
    double d = 0.0;
    short exp = 0;
    CHECK(fbuild(&f, 5.25f, -2) == -1 && f == 1.3125f);
    CHECK(lbuild(&d, -7.25, 3) == -1 && d == -58.0);
    CHECK(lunscale(&exp, &d) == -1 && exp == 6 && d == -0.90625);
    d = 0.125;
    CHECK(unscale(&exp, &d) == -1 && exp == -2 && d == 0.5);
    double y = yn_call(1, 1.0);
    CHECK(y < -0.7 && y > -0.8 && y == y1_call(1.0));
    CHECK(!set_env(defaults));
    CHECK(exception(1, 20, 2.25, -0.25, 0x1f80, NULL) < -1e300);
    CHECK(test_flags(31) == 4);
    CHECK(!set_round(0x200));
    CHECK(nearby(1.25f) == 2.0f && test_flags(31) == 0);
    CHECK(integer(-1.25) == -1.0 && test_flags(31) == 1);
    CHECK(round32(1.25) == 2 && round64f(-3.75f) == -3);
    CHECK(round64(4294967296.125) == INT64_C(4294967297));
    CHECK(!set_env(initial));
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_os_math");
    return 0;
}
