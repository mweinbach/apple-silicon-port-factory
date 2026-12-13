// Round-trip scalar IEEE word helpers and a mixed XMM/GP Horner call.
#undef _WIN32_WINNT
#include "check.h"
#define FIND(R, F, N, ...)                                      \
    R(WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F)
#define LOAD(T, N) \
    T N = 0;       \
    memcpy(&N, storage + 1, sizeof N)
#define STORE(T, V)                            \
    do {                                       \
        T val = (V);                           \
        memcpy(storage + 1, &val, sizeof val); \
    } while (0)
#define GET(N) memcpy(&(N), storage + 1, sizeof(N))

static int numeric(const char *name, int v, int managed) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    FIND(SHORT, norm, managed ? "?_Dnorm@@YAFPEAG@Z" : "_Dnorm", USHORT *);
    FIND(SHORT, fnorm, managed ? "?_FDnorm@@YAFPEAG@Z" : "_FDnorm", USHORT *);
    FIND(double, poly, managed ? "?_Poly@@YANNPEBNH@Z" : "_Poly", double, const double *, int);
    FIND(double, lpoly, managed ? "?_LPoly@@YAOOPEBOH@Z" : "_LPoly", double, const double *, int);
    BYTE storage[26];
    memset(storage, 0xb5, sizeof storage);
    const double coefficients[] = {2, -3, 4};
    memcpy(storage + 1, coefficients, sizeof coefficients);
    CHECK(poly(3.5, (double *)(storage + 1), 2) == 18.0);
    CHECK(lpoly(-2, (double *)(storage + 1), 2) == 18.0);
    CHECK(poly(11.0, (double *)(storage + 1), 0) == 2.0);
    CHECK(lpoly(11.0, (double *)(storage + 1), 1) == 19.0);
    memset(storage, 0xb5, sizeof storage);
    STORE(DWORD, 0x80000001U);
    CHECK(fnorm((USHORT *)(storage + 1)) == -22);
    LOAD(DWORD, word);
    CHECK(word == 0x80000000U && storage[5] == 0xb5);
    STORE(ULONGLONG, 3ULL);
    CHECK(norm((USHORT *)(storage + 1)) == -50);
    LOAD(ULONGLONG, wide);
    CHECK(wide == 0x0008000000000000ULL && storage[9] == 0xb5);
    if (v == 80 || v >= 110) {
        BYTE power[4] = {0xa4, 0xff, 0xff, 0xa4};
        FIND(SHORT, unscale, managed ? "?_Dunscale@@YAFPEAFPEAN@Z" : "_Dunscale", SHORT *, double *);
        FIND(SHORT, lunscale, managed ? "?_LDunscale@@YAFPEAFPEAO@Z" : "_LDunscale", SHORT *, double *);
        FIND(SHORT, funscale, managed ? "?_FDunscale@@YAFPEAFPEAM@Z" : "_FDunscale", SHORT *, float *);
        STORE(ULONGLONG, 1ULL);
        CHECK(unscale((SHORT *)(power + 1), (double *)(storage + 1)) == -1);
        SHORT e;
        memcpy(&e, power + 1, 2);
        GET(wide);
        CHECK(e == -1073 && wide == 0x3fe0000000000000ULL);
        STORE(double, -12.0);
        CHECK(lunscale((SHORT *)(power + 1), (double *)(storage + 1)) == -1);
        memcpy(&e, power + 1, 2);
        LOAD(double, dbl);
        CHECK(e == 4 && dbl == -0.75);
        STORE(DWORD, 0xff800123U);
        CHECK(funscale((SHORT *)(power + 1), (float *)(storage + 1)) == 2);
        memcpy(&e, power + 1, 2);
        GET(word);
        CHECK(e == 0 && word == 0xff800123U);
        CHECK(power[0] == 0xa4 && power[3] == 0xa4);
    }
    if (v >= 110) {
        FIND(SHORT, dint, "_Dint", double *, SHORT);
        FIND(SHORT, ldint, "_LDint", double *, SHORT);
        FIND(SHORT, fdint, "_FDint", float *, SHORT);
        STORE(double, -3.75);
        CHECK(dint((double *)(storage + 1), 1) == -1);
        LOAD(double, value);
        CHECK(value == -3.5);
        CHECK(ldint((double *)(storage + 1), -2) == -1);
        GET(wide);
        CHECK(wide == 0x8000000000000000ULL);
        STORE(float, 9.0f);
        CHECK(fdint((float *)(storage + 1), 0) == 0);
        CHECK(fdint((float *)(storage + 1), -2) == -1);
        LOAD(float, small);
        CHECK(small == 8.0f);
    }
    if (v == 120) {
        FIND(USHORT *, lo, "_Plsw", double *);
        FIND(USHORT *, hi, "_Pmsw", double *);
        FIND(USHORT *, llo, "_LPlsw", double *);
        FIND(USHORT *, lhi, "_LPmsw", double *);
        FIND(USHORT *, flo, "_FPlsw", float *);
        FIND(USHORT *, fhi, "_FPmsw", float *);
        CHECK((BYTE *)lo((double *)(storage + 1)) == storage + 1 &&
              (BYTE *)hi((double *)(storage + 1)) == storage + 7);
        CHECK((BYTE *)llo((double *)(storage + 1)) == storage + 1 &&
              (BYTE *)lhi((double *)(storage + 1)) == storage + 7);
        CHECK((BYTE *)flo((float *)(storage + 1)) == storage + 1 &&
              (BYTE *)fhi((float *)(storage + 1)) == storage + 3);
    }
    CHECK(storage[0] == 0xb5 && storage[9] == 0xb5 && storage[25] == 0xb5);
    return 0;
}
int main(void) {
    CHECK(numeric("msvcp60.dll", 60, 0) == 0);
    CHECK(numeric("msvcp80.dll", 80, 0) == 0);
    CHECK(numeric("msvcp90.dll", 90, 0) == 0);
    CHECK(numeric("msvcp100.dll", 100, 0) == 0);
    CHECK(numeric("msvcp110.dll", 110, 0) == 0);
    CHECK(numeric("msvcp120.dll", 120, 0) == 0);
    CHECK(numeric("msvcm80.dll", 80, 1) == 0);
    puts("msvcp_floatbits ok");
    puts("PASS msvcp_floatbits");
    return 0;
}
