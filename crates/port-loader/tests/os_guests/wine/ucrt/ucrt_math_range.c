#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <limits.h>

/* MSVC x64 uses binary64 for long double and 32-bit long. Avoid MinGW
 * builtins by resolving each spelling independently through the PE loader. */
typedef union {
    uint64_t u;
    double f;
} dword64;
typedef union {
    uint32_t u;
    float f;
} dword32;

#define ROUND(FN, X, WANT, E)   \
    do {                        \
        *status = 7;            \
        CHECK(FN(X) == (WANT)); \
        CHECK(*status == (E));  \
    } while (0)
#define INVALID(FN, X, Y, E)   \
    do {                       \
        *status = 7;           \
        double res = FN(X, Y); \
        CHECK(res != res);     \
        CHECK(*status == (E)); \
    } while (0)

static int provider(HMODULE h, int vc120) {
    static const char *const names[][4] = {
        {"lround", "llround", "remainder", "ilogb"},
        {"lroundl", "llroundl", "remainderl", "ilogbl"},
        {"_o_lround", "_o_llround", "_o_remainder", NULL},
        {"_o_lroundl", "_o_llroundl", "_o_remainderl", NULL},
    };
    static const char *const single[][3] = {
        {"lroundf", "llroundf", "remainderf"},
        {"_o_lroundf", "_o_llroundf", "_o_remainderf"},
    };
    int *(__cdecl * get_status)(void) = (void *)GetProcAddress(h, "_errno");
    CHECK(get_status);
    int *status = get_status();
    CHECK(status);
    const dword64 qnan = {.u = UINT64_C(0x7ff8000000000011)};
    const dword64 inf = {.u = UINT64_C(0x7ff0000000000000)};
    const dword64 sub = {.u = UINT64_C(1)};
    const dword32 subf = {.u = UINT32_C(1)};
    for (int i = 0; i < (vc120 ? 2 : 4); ++i) {
        int32_t(__cdecl * i32)(double) = (void *)GetProcAddress(h, names[i][0]);
        int64_t(__cdecl * i64)(double) = (void *)GetProcAddress(h, names[i][1]);
        double(__cdecl * rem)(double, double) = (void *)GetProcAddress(h, names[i][2]);
        CHECK(i32 && i64 && rem);
        ROUND(i32, 2.5, 3, 7);
        ROUND(i32, -2.5, -3, 7);
        ROUND(i32, -2147483648.25, INT32_MIN, 7);
        ROUND(i32, 2147483647.25, INT32_MAX, 7);
        ROUND(i32, 2147483647.5, 0, EDOM);
        ROUND(i32, -2147483648.5, 0, EDOM);
        ROUND(i32, qnan.f, 0, EDOM);
        ROUND(i32, inf.f, 0, EDOM);
        ROUND(i64, -0.5, -1, 7);
        ROUND(i64, -0x1p63, INT64_MIN, 7);
        ROUND(i64, 0x1.fffffffffffffp62, INT64_MAX - 1023, 7);
        ROUND(i64, 0x1p63, 0, EDOM);
        ROUND(i64, -0x1.0000000000001p63, 0, EDOM);
        ROUND(i64, qnan.f, 0, EDOM);
        *status = 7;
        CHECK(rem(5, 2) == 1 && rem(7, 2) == -1 && rem(-7, 2) == 1);
        CHECK(((dword64){.f = rem(-0.0, 1)}).u == (UINT64_C(1) << 63));
        CHECK(*status == 7);
        INVALID(rem, 1, -0.0, EDOM);
        INVALID(rem, inf.f, 1, EDOM);
        INVALID(rem, qnan.f, 1, vc120 ? EDOM : 7);
        INVALID(rem, 1, qnan.f, vc120 ? EDOM : 7);
        if (names[i][3]) {
            int32_t(__cdecl * exponent)(double) = (void *)GetProcAddress(h, names[i][3]);
            CHECK(exponent);
            ROUND(exponent, -0.0, INT32_MIN, 7);
            ROUND(exponent, qnan.f, INT32_MAX, 7);
            ROUND(exponent, -inf.f, INT32_MAX, 7);
            ROUND(exponent, -0x1.4p-31, -31, 7);
            ROUND(exponent, sub.f, -1074, 7);
        }
    }
    for (int i = 0; i < (vc120 ? 1 : 2); ++i) {
        int32_t(__cdecl * i32)(float) = (void *)GetProcAddress(h, single[i][0]);
        int64_t(__cdecl * i64)(float) = (void *)GetProcAddress(h, single[i][1]);
        float(__cdecl * rem)(float, float) = (void *)GetProcAddress(h, single[i][2]);
        CHECK(i32 && i64 && rem);
        ROUND(i32, -1.5f, -2, 7);
        ROUND(i32, -0x1p31f, INT32_MIN, 7);
        ROUND(i32, 0x1p31f, 0, EDOM);
        ROUND(i64, 2.5f, 3, 7);
        ROUND(i64, -0x1p63f, INT64_MIN, 7);
        ROUND(i64, 0x1p63f, 0, EDOM);
        ROUND(i64, (float)qnan.f, 0, EDOM);
        *status = 7;
        CHECK(rem(5, 2) == 1 && rem(7, 2) == -1 && rem(-7, 2) == 1);
        CHECK(((dword32){.f = rem(-0.0f, 1)}).u == (UINT32_C(1) << 31));
        CHECK(*status == 7);
        INVALID(rem, 1, 0, EDOM);
        INVALID(rem, (float)inf.f, 1, EDOM);
        INVALID(rem, (float)qnan.f, 1, vc120 ? EDOM : 7);
        INVALID(rem, 1, (float)qnan.f, vc120 ? EDOM : 7);
    }
    int32_t(__cdecl * exponent)(float) = (void *)GetProcAddress(h, "ilogbf");
    CHECK(exponent);
    ROUND(exponent, 0.0f, INT32_MIN, 7);
    ROUND(exponent, (float)qnan.f, INT32_MAX, 7);
    ROUND(exponent, (float)inf.f, INT32_MAX, 7);
    ROUND(exponent, 0x1.8p13f, 13, 7);
    ROUND(exponent, subf.f, -149, 7);
    return 0;
}

int main(void) {
    HMODULE u = LoadLibraryW(L"ucrtbase.dll"), v = LoadLibraryW(L"msvcr120.dll");
    CHECK(u && v);
    CHECK(provider(u, 0) == 0);
    CHECK(provider(v, 1) == 0);
    CHECK(FreeLibrary(v));
    CHECK(FreeLibrary(u));
    puts("PASS ucrt_math_range");
    return 0;
}
