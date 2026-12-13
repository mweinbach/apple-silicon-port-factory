// Distinguish VC12 remainder NaN errors from remquo, then verify the six
// scalbn and scalbln aliases reach the same registered ldexp callback.
#undef _WIN32_WINNT
#include "check.h"

typedef union {
    uint64_t bits;
    double x;
} D;
typedef struct {
    int type;
    const char *name;
    double x, y, retval;
} Error;
typedef int(__cdecl *Hook)(Error *);
typedef void(__cdecl *SetHook)(Hook);
typedef int *(__cdecl *ErrnoSlot)(void);
typedef double(__cdecl *Binary)(double, double);
typedef float(__cdecl *BinaryF)(float, float);
typedef double(__cdecl *Quotient)(double, double, int *);
typedef float(__cdecl *QuotientF)(float, float, int *);
typedef double(__cdecl *Scale)(double, int);
typedef float(__cdecl *ScaleF)(float, int);
#define LOAD(t, n)                             \
    t p_##n = (void *)GetProcAddress(crt, #n); \
    CHECK(p_##n)

static int __cdecl replace_range(Error *e) {
    if (!e || !e->name || strcmp(e->name, "ldexp") || e->x != -2.0)
        return 0;
    if (e->type == 3 && e->y == 2048.0 && e->retval < -1.0e300)
        e->retval = 8.25;
    else if (e->type == 4 && e->y == -2048.0 && e->retval == 0.0)
        e->retval = -9.25;
    else
        return 0;
    return 1;
}

static int check_math(const WCHAR *dll) {
    HMODULE crt = LoadLibraryW(dll);
    CHECK(crt);
    LOAD(ErrnoSlot, _errno);
    LOAD(SetHook, __setusermatherr);
    LOAD(Binary, remainder);
    LOAD(Binary, remainderl);
    LOAD(BinaryF, remainderf);
    LOAD(Quotient, remquo);
    LOAD(Quotient, remquol);
    LOAD(QuotientF, remquof);
    LOAD(Scale, scalbn);
    LOAD(Scale, scalbnl);
    LOAD(Scale, scalbln);
    LOAD(Scale, scalblnl);
    LOAD(ScaleF, scalbnf);
    LOAD(ScaleF, scalblnf);
    const double nan = ((D){.bits = 0x7ff8000000000071ull}).x;
    const double inf = ((D){.bits = 0x7ff0000000000000ull}).x;
    int *err = p__errno();
    CHECK(err);
    unsigned char temp[6];
    memset(temp, 0x5a, sizeof(temp));
    int *out = (void *)(temp + 1);
    int q;
    Binary remainders[] = {p_remainder, p_remainderl};
    Quotient quotients[] = {p_remquo, p_remquol};
    for (int i = 0; i < 2; ++i) {
        Binary rem = remainders[i];
        Quotient quo = quotients[i];
        *err = 71;
        CHECK(rem(3.0, 2.0) == -1.0 && rem(5.0, 2.0) == 1.0);
        CHECK(rem(42.0, inf) == 42.0 && *err == 71);
        CHECK(((D){.x = rem(-4.0, 2.0)}).bits == 0x8000000000000000ull);
        double args[][2] = {{nan, 42.0}, {0.0, nan}, {inf, 3.0}, {1.0, -0.0}, {inf, inf}};
        for (int j = 0; j < 5; ++j) {
            *err = 72;
            double v = rem(args[j][0], args[j][1]);
            CHECK(v != v && *err == 33);
            *err = 73;
            float f = p_remainderf((float)args[j][0], (float)args[j][1]);
            CHECK(f != f && *err == 33);
        }
        *err = 74;
        CHECK(quo(-4294967303.5, 1.0, out) == 0.5);
        memcpy(&q, temp + 1, sizeof(q));
        CHECK(q == -8 && *err == 74);
        double v = quo(nan, 42.0, out);
        memcpy(&q, temp + 1, sizeof(q));
        CHECK(v != v && !q && *err == 74);
        v = quo(42.0, 0.0, out);
        memcpy(&q, temp + 1, sizeof(q));
        CHECK(v != v && !q && *err == 33);
    }
    CHECK(p_remquof(65543.5f, 1.0f, out) == -0.5f);
    memcpy(&q, temp + 1, sizeof(q));
    CHECK(q == 65544 && temp[0] == 0x5a && temp[5] == 0x5a);
    p___setusermatherr(replace_range);
    *err = 75;
    Scale doubles[] = {p_scalbn, p_scalbnl, p_scalbln, p_scalblnl};
    ScaleF singles[] = {p_scalbnf, p_scalblnf};
    for (int i = 0; i < 4; ++i) {
        Scale fn = doubles[i];
        CHECK(((D){.x = fn(0.0, 1024)}).bits == 0);
        double tiny = fn(1e-300, 1024);
        CHECK(tiny > 1e8 && tiny < 2e8);
        CHECK(fn(-2.0, 2048) == 8.25 && fn(-2.0, -2048) == -9.25);
    }
    for (int i = 0; i < 2; ++i) {
        ScaleF fn = singles[i];
        CHECK(fn(0.0f, 200) == 0.0f);
        float tiny = fn(1e-35f, 130);
        CHECK(tiny > 1e4f && tiny < 2e4f);
        CHECK(fn(-2.0f, 2048) == 8.25f && fn(-2.0f, -2048) == -9.25f);
    }
    CHECK(*err == 75);
    p___setusermatherr(NULL);
    CHECK(p_scalbln(1.0, 2048) == inf && *err == 34);
    CHECK(FreeLibrary(crt));
    return 0;
}

int main(void) {
    CHECK(!check_math(L"msvcr120.dll"));
    CHECK(!check_math(L"msvcr120_app.dll"));
    puts("PASS crt_vc120_remainder");
    return 0;
}
