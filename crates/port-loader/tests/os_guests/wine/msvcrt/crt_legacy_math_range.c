// Exercise Win64 floating-point argument positions and independent CRT
// _matherr registrations with a real guest callback and writable result.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    int type;
    const char *name;
    double x, y, retval;
} Error;
_Static_assert(sizeof(Error) == 40, "_exception layout");

typedef int(__cdecl *Hook)(Error *);
typedef void(__cdecl *SetHook)(Hook);
typedef double(__cdecl *Unary)(double);
typedef double(__cdecl *Bessel)(int, double);
typedef struct {
    double x, y;
} Complex;
typedef double(__cdecl *Magnitude)(Complex);
typedef double(__cdecl *Scale)(double, int);
typedef float(__cdecl *ScaleF)(float, int);
typedef float(__cdecl *UnaryF)(float);
typedef double(__cdecl *Parts)(double, double *);
typedef double(__cdecl *Base2)(double, int *);
typedef int *(__cdecl *ErrorSlot)(void);

// A guest integer-returning callback may overwrite XMM0. Its value must
// never escape as the outer function's floating-point result.
static int handled(void) {
#if defined(__x86_64__) && (defined(__clang__) || defined(__GNUC__))
    static const double poison = -777.875;
    __asm__ volatile("movsd %0, %%xmm0" : : "m"(poison) : "xmm0");
#endif
    return 1;
}

static SetHook legacy_set;
static int handle(int id, Error *e) {
    if (!e || !e->name)
        return 0;
    if (!strcmp(e->name, "ldexp") && e->x == -2.0) {
        if (e->type == 3 && e->y == 2048.0 && e->retval < -1.0e300) {
            e->retval = id + 2.5;
            return handled();
        }
        if (e->type == 4 && e->y == -2048.0 && e->retval == 0.0) {
            e->retval = id + 3.5;
            return handled();
        }
    }
    if (e->y != 0.0)
        return 0;
    if (e->type == 2 && !strcmp(e->name, "_logb") && e->x == 0.0 && e->retval < -1.0e300) {
        e->retval = id + 1.5;
        return handled();
    }
    if (e->type == 3 && !strcmp(e->name, "expf") && e->x == 100.0 && e->retval > 1.0e300) {
        e->retval = id + 4.5;
        return handled();
    }
    if (e->type == 4 && !strcmp(e->name, "expf") && e->x == -150.0 && e->retval == 0.0) {
        e->retval = id + 5.5;
        return handled();
    }
    if (e->type == 1 && !strcmp(e->name, "tanh") && e->x != e->x && e->retval != e->retval) {
        e->retval = id;
        return handled();
    }
    if (e->type == 2 && !strcmp(e->name, "_yn") && e->x == 3.0 && e->retval < -1.0e300) {
        e->retval = -id;
        return handled();
    }
    if (e->type == 3 && !strcmp(e->name, "exp") && e->x == 1000.0 && e->retval > 1.0e300) {
        e->retval = id + 0.5;
        return handled();
    }
    if (id == 1 && e->type == 1 && !strcmp(e->name, "atan") && e->x != e->x) {
        legacy_set(NULL);
        e->retval = 15.5;
        // Decline but retain the changed return value.
    }
    return 0;
}

#define HOOK(num)                                \
    static int __cdecl handler_##num(Error *e) { \
        return handle(num, e);                   \
    }
HOOK(1)
HOOK(2) HOOK(3) HOOK(4) HOOK(5)
    HOOK(6) static const Hook handlers[] = {handler_1, handler_2, handler_3, handler_4, handler_5, handler_6};
static const WCHAR *names[] = {L"msvcrt.dll",   L"msvcr80.dll",  L"msvcr90.dll",
                               L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};

int main(void) {
    HMODULE loaded[6];
    SetHook set[6];
    uint64_t bits = UINT64_C(0xfff8000123456789);
    double nan;
    memcpy(&nan, &bits, sizeof(nan));
    for (int i = 0; i < 6; ++i) {
        loaded[i] = LoadLibraryW(names[i]);
        CHECK(loaded[i]);
        set[i] = (void *)GetProcAddress(loaded[i], "__setusermatherr");
        CHECK(set[i]);
        set[i](handlers[i]);
    }
    legacy_set = set[0];
    for (int i = 0; i < 6; ++i) {
        HMODULE crt = loaded[i];
#define LOAD(type, symbol)                                   \
    type fn_##symbol = (void *)GetProcAddress(crt, #symbol); \
    CHECK(fn_##symbol)
        LOAD(Unary, tanh);
        LOAD(Unary, exp);
        LOAD(Bessel, _yn);
        LOAD(Bessel, _jn);
        LOAD(Magnitude, _cabs);
        LOAD(Scale, _scalb);
        LOAD(ScaleF, _scalbf);
        LOAD(UnaryF, expf);
        LOAD(Unary, _logb);
        LOAD(Parts, modf);
        LOAD(Base2, frexp);
        LOAD(ErrorSlot, _errno);
        int *error = fn__errno();
        CHECK(error);
        *error = 73;
        CHECK(fn_tanh(nan) == (double)(i + 1));
        CHECK(fn__jn(0, 0.0) == 1.0);
        CHECK(fn__yn(3, 0.0) == -(double)(i + 1));
        CHECK(fn_exp(1000.0) == (double)(i + 1) + 0.5);
        CHECK(fn__logb(-0.0) == (double)(i + 1) + 1.5);
        CHECK(fn__scalb(-2.0, 2048) == (double)(i + 1) + 2.5);
        CHECK(fn__scalbf(-2.0f, -2048) == (float)(i + 1) + 3.5f);
        CHECK(fn_expf(100.0f) == (float)(i + 1) + 4.5f);
        CHECK(fn_expf(-150.0f) == (float)(i + 1) + 5.5f);
        CHECK(*error == 73);
        CHECK(fn__cabs((Complex){3.0, -4.0}) == 5.0);
        CHECK(fn__scalb(1.5, -2) == 0.375);
        double integer = -99.0;
        int exponent = -42;
        CHECK(fn_modf(-3.25, &integer) == -0.25 && integer == -3.0);
        CHECK(fn_frexp(-24.0, &exponent) == -0.75 && exponent == 5);
        if (!i) {
            LOAD(Unary, atan);
            CHECK(fn_atan(nan) == 15.5 && *error == 33);
            CHECK(fn_tanh(nan) != 1.0);
        }
    }
    for (int i = 5; i >= 0; --i) {
        set[i](NULL);
        CHECK(FreeLibrary(loaded[i]));
    }
    puts("PASS crt_legacy_math_range");
    return 0;
}
