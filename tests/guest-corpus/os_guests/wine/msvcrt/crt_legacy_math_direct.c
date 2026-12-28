// Validate the shared x64 CRT math paths through actual DLL lookup,
// including the decorated x87 aggregate, mixed GPR/XMM calls and negative
// controls for VC90's missing _chgsignf and MSVCRT-only frexpf.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    double x, y;
} Complex;
typedef struct {
    uint32_t lo, hi, word;
} Packed80;
typedef union {
    uint64_t bits;
    double number;
} D;
typedef union {
    uint32_t bits;
    float number;
} F;
typedef double(__cdecl *Unary)(double);
typedef float(__cdecl *UnaryF)(float);
typedef double(__cdecl *Binary)(double, double);
typedef float(__cdecl *BinaryF)(float, float);
typedef int(__cdecl *Class)(double);
typedef int(__cdecl *ClassF)(float);
typedef double(__cdecl *ComplexAbs)(Complex);
typedef double(__cdecl *Scale)(double, int);
typedef double(__cdecl *Split)(double, int *);
typedef float(__cdecl *SplitF)(float, int *);
typedef double(__cdecl *Parts)(double, double *);
typedef float(__cdecl *PartsF)(float, float *);
typedef int(__cdecl *Convert)(Packed80, int, int, void *);
typedef int *(__cdecl *ErrnoSlot)(void);

#define LOAD(t, n)                             \
    t p_##n = (void *)GetProcAddress(crt, #n); \
    CHECK(p_##n)
#define EXPECT(t, n, args, value)     \
    do {                              \
        LOAD(t, n);                   \
        CHECK(p_##n args == (value)); \
    } while (0)
#define PAIR_UNARY(name, arg, expected)                            \
    do {                                                           \
        LOAD(Unary, name);                                         \
        LOAD(UnaryF, name##f);                                     \
        double d = p_##name((arg));                                \
        float f = p_##name##f((float)(arg));                       \
        CHECK((expected) - 1e-12 <= d && d <= (expected) + 1e-12); \
        CHECK((expected) - 1e-5 <= f && f <= (expected) + 1e-5);   \
    } while (0)
#define PAIR_BINARY(name, x, y, expected)                          \
    do {                                                           \
        LOAD(Binary, name);                                        \
        LOAD(BinaryF, name##f);                                    \
        double d = p_##name((x), (y));                             \
        float f = p_##name##f((float)(x), (float)(y));             \
        CHECK((expected) - 1e-12 <= d && d <= (expected) + 1e-12); \
        CHECK((expected) - 1e-5 <= f && f <= (expected) + 1e-5);   \
    } while (0)

static int exercise(const WCHAR *dll, int version) {
    HMODULE crt = LoadLibraryW(dll);
    CHECK(crt);
    D nan = {.bits = UINT64_C(0x7ff0000000011234)};
    F nanf = {.bits = 0x7f801234};
    D inf = {.bits = UINT64_C(0x7ff0000000000000)};
    F inff = {.bits = 0x7f800000};
    EXPECT(ComplexAbs, _cabs, ((Complex){-3.0, 4.0}), 5.0);
    EXPECT(Unary, _chgsign, (-2.0), 2.0);
    if (version == 90) {
        CHECK(GetProcAddress(crt, "_chgsignf") == NULL);
    } else {
        EXPECT(UnaryF, _chgsignf, (-2.0f), 2.0f);
    }
    PAIR_BINARY(_copysign, 3.0, -0.0, -3.0);
    PAIR_BINARY(_hypot, 3.0, -4.0, 5.0);
    EXPECT(Class, _finite, (inf.number), 0);
    EXPECT(ClassF, _finitef, (inff.number), 0);
    EXPECT(Class, _fpclass, (nan.number), 1);
    EXPECT(ClassF, _fpclassf, (nanf.number), 1);
    EXPECT(Class, _isnan, (nan.number), 1);
    EXPECT(ClassF, _isnanf, (nanf.number), 1);
    EXPECT(UnaryF, _logbf, (0.125f), -3.0f);
    LOAD(ErrnoSlot, _errno);
    int *error = p__errno();
    CHECK(error);
    LOAD(Binary, _nextafter);
    LOAD(BinaryF, _nextafterf);
    *error = 62;
    D smallest = {.number = p__nextafter(0.0, 1.0)};
    CHECK(smallest.bits == 1 && *error == 34);
    *error = 62;
    F tiny = {.number = p__nextafterf(0.0f, -1.0f)};
    CHECK(tiny.bits == 0x80000001 && *error == 34);
    *error = 62;
    F signed_zero = {.number = p__nextafterf(0.0f, -0.0f)};
    CHECK(signed_zero.bits == 0x80000000 && *error == 62);
    D zero = {.number = p__nextafter(0.0, 0.0)};
    CHECK(zero.bits == 0 && *error == 34);
    PAIR_UNARY(acos, 0.0, 1.5707963267948966);
    PAIR_UNARY(asin, 0.5, 0.5235987755982988);
    PAIR_UNARY(atan, 1.0, 0.7853981633974483);
    PAIR_BINARY(atan2, -1.0, -1.0, -2.356194490192345);
    PAIR_UNARY(ceil, -3.25, -3.0);
    PAIR_UNARY(cos, 0.5, 0.8775825618903728);
    PAIR_UNARY(cosh, 0.5, 1.1276259652063807);
    EXPECT(Unary, fabs, (-3.5), 3.5);
    PAIR_UNARY(floor, -3.25, -4.0);
    PAIR_BINARY(fmod, -5.5, 2.0, -1.5);
    PAIR_UNARY(log, 2.0, 0.6931471805599453);
    PAIR_UNARY(log10, 100.0, 2.0);
    PAIR_BINARY(pow, 2.0, -3.0, 0.125);
    PAIR_UNARY(sin, 0.5, 0.479425538604203);
    PAIR_UNARY(sinh, 0.5, 0.5210953054937474);
    PAIR_UNARY(sqrt, 2.0, 1.4142135623730951);
    PAIR_UNARY(tan, 0.5, 0.5463024898437905);
    EXPECT(Scale, ldexp, (1.5, -2), 0.375);
    LOAD(Split, frexp);
    int e = 0x1234;
    CHECK(p_frexp(inf.number, &e) == inf.number && e == 0x1234);
    CHECK(p_frexp(-24.0, &e) == -0.75 && e == 5);
    if (version == 0) {
        LOAD(SplitF, frexpf);
        CHECK(p_frexpf(-1.5f, &e) == -0.75f && e == 1);
    } else {
        CHECK(GetProcAddress(crt, "frexpf") == NULL);
    }
    LOAD(Parts, modf);
    LOAD(PartsF, modff);
    unsigned char output[28];
    memset(output, 0x5a, sizeof(output));
    CHECK(p_modf(-3.25, (double *)(output + 1)) == -0.25);
    double integral;
    memcpy(&integral, output + 1, sizeof(integral));
    CHECK(integral == -3.0 && output[0] == 0x5a && output[9] == 0x5a);
    CHECK(p_modff(5.125f, (float *)(output + 11)) == 0.125f);
    float integral_f;
    memcpy(&integral_f, output + 11, sizeof(integral_f));
    CHECK(integral_f == 5.0f && output[10] == 0x5a && output[15] == 0x5a);
    Convert decimal = (void *)GetProcAddress(crt, "$I10_OUTPUT");
    CHECK(decimal);
    memset(output, 0x5a, sizeof(output));
    CHECK(decimal((Packed80){1, 0x80000000, 0x3fff}, 21, 0, output + 1));
    CHECK(output[1] == 1 && !output[2] && output[3] == ' ' && output[4] == 21);
    CHECK(!memcmp(output + 5, "100000000000000000011", 22));
    CHECK(output[0] == 0x5a && output[27] == 0x5a);
    CHECK(FreeLibrary(crt));
    return 0;
}

int main(void) {
    CHECK(!exercise(L"msvcrt.dll", 0));
    CHECK(!exercise(L"msvcr80.dll", 80));
    CHECK(!exercise(L"msvcr90.dll", 90));
    CHECK(!exercise(L"msvcr100.dll", 100));
    CHECK(!exercise(L"msvcr110.dll", 110));
    CHECK(!exercise(L"msvcr120.dll", 120));
    CHECK(!exercise(L"msvcr120_app.dll", 120));
    puts("PASS crt_legacy_math_direct");
    return 0;
}
