#undef _WIN32_WINNT
#include "check.h"

#define BIND(ret, variable, symbol, args)                              \
    ret(__cdecl *variable) args = (void *)GetProcAddress(crt, symbol); \
    CHECK(variable != NULL)

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    BIND(int, get_env, "fegetenv", (uint32_t *));
    BIND(int, set_env, "fesetenv", (const uint32_t *));
    BIND(int, get_flags, "fegetexceptflag", (uint32_t *, int));
    BIND(int, set_flags, "fesetexceptflag", (const uint32_t *, int));
    BIND(int, clear_flags, "feclearexcept", (int));
    BIND(int, test_flags, "fetestexcept", (int));
    BIND(void, set_control, "_set_controlfp", (unsigned int, unsigned int));
    BIND(int, rounding, "fegetround", (void));
    BIND(int, get_fma, "_get_FMA3_enable", (void));
    BIND(int, set_fma, "_set_FMA3_enable", (int));
    BIND(short, scale, "_dscale", (double *, long));
    BIND(short, unscale, "_ldunscale", (short *, double *));
    BIND(short, build, "_dexp", (double *, double, long));
    BIND(short, fbuild, "_fdexp", (float *, float, long));
    BIND(short, truncate_at, "_ld_int", (double *, short));
    BIND(double, polynomial, "_dpoly", (double, const double *, int));
    BIND(float, fpoly, "_fdpoly", (float, const float *, int));
    BIND(double, quadrant_sine, "_ldsin", (double, unsigned int));
    BIND(float, logarithm, "_fdlog", (float, int));

    uint32_t saved[2], defaults[2] = {0, 0};
    unsigned char raw[10];
    memset(raw, 0xcc, sizeof(raw));
    uint32_t *odd = (void *)(raw + 1);
    CHECK(!get_env(saved) && !set_env(defaults));
    set_control(0x200, 0x300);
    CHECK(rounding() == 0x200);
    uint32_t word = 0x1f00001f;
    CHECK(!set_flags(&word, 9));
    CHECK(!clear_flags(1) && test_flags(31) == 8);
    CHECK(!set_flags(NULL, 0));
    CHECK(!get_flags(odd, 31));
    memcpy(&word, raw + 1, 4);
    CHECK(word == 0x08000008 && raw[0] == 0xcc && raw[5] == 0xcc);
    CHECK(!get_env(odd));
    CHECK(!set_env(defaults) && !test_flags(31) && !rounding());
    CHECK(!set_env(odd) && test_flags(31) == 8 && rounding() == 0x200);
    CHECK(raw[0] == 0xcc && raw[9] == 0xcc);
    CHECK(!set_env(defaults));

    int initial_fma = get_fma();
    CHECK(!set_fma(0) && !get_fma());
    int enabled = set_fma(1);
    CHECK(get_fma() == enabled);
    CHECK(set_fma(initial_fma) == initial_fma);
    const double p[] = {3.0, 4.0, 5.0};
    const float pf[] = {-3.0f, 4.0f, 5.0f};
    CHECK(polynomial(2.0, p, 2) == 31.0);
    CHECK(fpoly(2.0f, pf, 2) == 25.0f);
    CHECK(logarithm(100.0f, -1) == 2.0f);
    CHECK(quadrant_sine(0.0, 7) == -1.0);
    double x = -6.0;
    short exp = -99;
    CHECK(unscale(&exp, &x) == -1 && x == -0.75 && exp == 3);
    CHECK(scale(&x, exp) == -1 && x == -6.0);
    x = 0.0;
    CHECK(build(&x, -23.5, -2) == -1 && x == -5.875);
    CHECK(truncate_at(&x, -1) == -1 && x == -5.5);
    float xf = 0.0f;
    CHECK(fbuild(&xf, 3.25f, 1) == -1 && xf == 6.5f);
    CHECK(!set_env(saved));
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_float");
    return 0;
}
