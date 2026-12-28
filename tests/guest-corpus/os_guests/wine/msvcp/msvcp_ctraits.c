// Check the guest register ABI for the two Win64 complex traits spellings.
#undef _WIN32_WINNT
#include "check.h"
#define METHOD(F, C, T, S) "?" F "@?$" C "@" T "@std@@SA" S "@Z"
#define RESOLVE(R, N, S, ...)                                   \
    R(WINAPI *N)(__VA_ARGS__) = (void *)GetProcAddress(dll, S); \
    CHECK(N != NULL)
#define REAL(C, T, R, INF, NANVAL)                                                         \
    do {                                                                                   \
        RESOLVE(BYTE, is_nan, METHOD("_Isnan", C, T, "_N" T), R);                          \
        RESOLVE(BYTE, is_inf, METHOD("_Isinf", C, T, "_N" T), R);                          \
        CHECK(is_nan(NANVAL) == 1 && !is_inf(NANVAL));                                     \
        CHECK(is_inf(-INF) == 1 && !is_nan(INF));                                          \
        CHECK(!is_inf(0.0) && !is_nan(-0.0));                                              \
        RESOLVE(R, angle, METHOD("atan2", C, T, T T T), R, R);                             \
        RESOLVE(R, power, METHOD("pow", C, T, T T T), R, R);                               \
        RESOLVE(R, scale, METHOD("ldexp", C, T, T T "H"), R, int);                         \
        RESOLVE(R, cosine, METHOD("cos", C, T, T T), R);                                   \
        RESOLVE(R, sine, METHOD("sin", C, T, T T), R);                                     \
        RESOLVE(R, exponential, METHOD("exp", C, T, T T), R);                              \
        RESOLVE(R, logarithm, METHOD("log", C, T, T T), R);                                \
        RESOLVE(R, root, METHOD("sqrt", C, T, T T), R);                                    \
        RESOLVE(R, ch, METHOD("_Cosh", C, T, T T T), R, R);                                \
        RESOLVE(R, sh, METHOD("_Sinh", C, T, T T T), R, R);                                \
        RESOLVE(SHORT, scaled, METHOD("_Exp", C, T, "FPEA" T T "F"), R *, R, SHORT);       \
        CHECK(angle(1, 0) > 1.57 && angle(0, 1) == 0);                                     \
        CHECK(power(3, 2) == 9 && scale(-5, -2) == -1.25 && scale(1, 8) == 256);           \
        CHECK(cosine(0) == 1 && sine(0) == 0 && exponential(0) == 1 && logarithm(1) == 0); \
        CHECK(root(4) == 2 && is_nan(root(-1)) && ch(0, 7) == 7 && sh(0, 4) == 0);         \
        BYTE guard[sizeof(R) + 2];                                                         \
        memset(guard, 0x48, sizeof guard);                                                 \
        R src = 0;                                                                         \
        memcpy(guard + 1, &src, sizeof src);                                               \
        CHECK(scaled((R *)(guard + 1), 3, -2) == -1);                                      \
        memcpy(&src, guard + 1, sizeof src);                                               \
        CHECK(src == (R)0.75);                                                             \
        CHECK(guard[0] == 0x48 && guard[sizeof(R) + 1] == 0x48);                           \
        CHECK(scaled((R *)(guard + 1), 0, 7) == 0);                                        \
        memcpy(&src, guard + 1, sizeof src);                                               \
        CHECK(src == 0);                                                                   \
    } while (0)
#define EXTRA(T, R)                                                                                     \
    do {                                                                                                \
        RESOLVE(R, tangent, METHOD("tan", "_Ctraits", T, T T), R);                                      \
        CHECK(tangent(0) == 0);                                                                         \
        RESOLVE(BYTE *, assign, "??4?$_Ctraits@" T "@std@@QEAAAEAV01@AEBV01@@Z", BYTE *, const BYTE *); \
        BYTE x[3] = {1, 2, 3};                                                                          \
        CHECK(assign(x + 1, x) == x + 1 && x[1] == 2);                                                  \
    } while (0)
#define SERIES(C)                                                  \
    do {                                                           \
        REAL(C, "M", float, __builtin_inff(), __builtin_nanf("")); \
        REAL(C, "N", double, __builtin_inf(), __builtin_nan(""));  \
        REAL(C, "O", double, __builtin_inf(), __builtin_nan(""));  \
    } while (0)

int main(void) {
    HMODULE dll = LoadLibraryA("msvcp60.dll");
    CHECK(dll);
    SERIES("_Ctr");
    for (unsigned i = 0; i < 2; ++i) {
        dll = LoadLibraryA(i == 0 ? "msvcp80.dll" : "msvcp90.dll");
        CHECK(dll);
        SERIES("_Ctraits");
        EXTRA("M", float);
        EXTRA("N", double);
        EXTRA("O", double);
    }
    puts("msvcp_ctraits ok");
    puts("PASS msvcp_ctraits");
    return 0;
}
