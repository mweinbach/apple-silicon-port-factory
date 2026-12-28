// MSVC complex.h uses two-component structures, including for long double
// (binary64 on Win64). Let the guest compiler lower the by-value arguments.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    double re, im;
} PairD;
typedef struct {
    float re, im;
} PairF;

#define LOAD(ret, symbol, ...)                                                     \
    ret(__cdecl *fn_##symbol)(__VA_ARGS__) = (void *)GetProcAddress(crt, #symbol); \
    CHECK(fn_##symbol != NULL)

static int check_crt(const WCHAR *name, int universal) {
    HMODULE crt = LoadLibraryW(name);
    CHECK(crt);
    LOAD(PairD, _LCbuild, double, double);
    LOAD(PairF, _FCbuild, float, float);
    LOAD(double, cabs, PairD);
    LOAD(float, normf, PairF);
    LOAD(PairD, csqrtl, PairD);
    LOAD(PairF, conjf, PairF);
    LOAD(PairD, cpow, PairD, PairD);
    LOAD(PairF, cexpf, PairF);
    LOAD(PairD, clog10, PairD);

    PairD a = fn__LCbuild(3.0, 4.0);
    PairF b = fn__FCbuild(3.0f, 4.0f);
    CHECK(fn_cabs(a) == 5.0 && fn_normf(b) == 25.0f);
    PairD d = fn_csqrtl(a);
    CHECK(d.re == 2.0 && d.im == 1.0);
    PairF f = fn_conjf(b);
    CHECK(f.re == 3.0f && f.im == -4.0f);
    d = fn_cpow(a, (PairD){2.0, 0.0});
    CHECK(d.re < -6.99999999 && d.re > -7.00000001);
    CHECK(d.im > 23.99999999 && d.im < 24.00000001);
    d = fn_clog10((PairD){100.0, 0.0});
    CHECK(d.re > 1.99999999 && d.re < 2.00000001 && d.im == 0.0);
    f = fn_cexpf((PairF){0.0f, -0.0f});
    uint64_t bits;
    memcpy(&bits, &f, sizeof(bits));
    CHECK(bits == UINT64_C(0x800000003f800000));

    if (universal) {
        LOAD(PairD, _Cmulcc, PairD, PairD);
        LOAD(PairD, _Cmulcr, PairD, double);
        LOAD(PairF, _FCmulcr, PairF, float);
        LOAD(int *, _errno, void);
        d = fn__Cmulcc(a, (PairD){2.0, -1.0});
        CHECK(d.re == 10.0 && d.im == 5.0);
        d = fn__Cmulcr(a, -0.5);
        f = fn__FCmulcr(b, 0.25f);
        CHECK(d.re == -1.5 && d.im == -2.0);
        CHECK(f.re == 0.75f && f.im == 1.0f);
        int *error = fn__errno();
        CHECK(error);
        *error = 123;
        f = fn_cexpf((PairF){90.0f, -0.0f});
        memcpy(&bits, &f, sizeof(bits));
        CHECK(*error == 34 && bits == UINT64_C(0x800000007f800000));
    }
    CHECK(FreeLibrary(crt));
    return 0;
}

int main(void) {
    CHECK(!check_crt(L"ucrtbase.dll", 1));
    CHECK(!check_crt(L"msvcr120.dll", 0));
    CHECK(!check_crt(L"msvcr120_app.dll", 0));
    puts("PASS crt_complex");
    return 0;
}
