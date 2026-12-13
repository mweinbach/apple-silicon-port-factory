// Binary64 "long double" and optional UTF-16 conversion status in MSVC 14.
#undef _WIN32_WINNT
#include "check.h"
#define FIND(R, F, N, ...)                                      \
    R(WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F)
#define PARSE(T, S, OVERFLOW)                                                                          \
    do {                                                                                               \
        FIND(T, plain, "_WSto" S, const WCHAR *, WCHAR **, LONG);                                      \
        FIND(T, detailed, "_WSto" S "x", const WCHAR *, WCHAR **, LONG, int *);                        \
        int status = -1;                                                                               \
        WCHAR *tail = NULL;                                                                            \
        BYTE storage[16];                                                                              \
        memset(storage, 0xa5, sizeof storage);                                                         \
        CHECK(detailed((WCHAR *)(input + 1), (WCHAR **)(storage + 1), -1, (int *)(storage + 11)) ==    \
              (T) - 12.5);                                                                             \
        memcpy(&tail, storage + 1, sizeof tail);                                                       \
        memcpy(&status, storage + 11, sizeof status);                                                  \
        CHECK((BYTE *)tail == input + 11 && status == 0);                                              \
        CHECK(storage[0] == 0xa5 && storage[9] == 0xa5 && storage[10] == 0xa5 && storage[15] == 0xa5); \
        CHECK(plain((WCHAR *)(input + 1), NULL, 1) == (T) - 1250);                                     \
        CHECK(plain(L"NaN", NULL, 0) != 0);                                                            \
        CHECK(detailed(L"bad", &tail, 0, &status) == 0 && status == 0 && *tail == 'b');                \
        CHECK(detailed(OVERFLOW, NULL, 0, &status) > 0 && status == 34);                               \
        CHECK(detailed(L"1", NULL, 50000, &status) > 0 && status == 0);                                \
    } while (0)

int main(void) {
    const char *const dlls[] = {"msvcp60.dll",  "msvcp80.dll",  "msvcp90.dll",  "msvcp100.dll",
                                "msvcp110.dll", "msvcp120.dll", "msvcp140.dll", "msvcp_win.dll"};
    for (unsigned i = 0; i < 8; ++i) {
        HMODULE dll = LoadLibraryA(dlls[i]);
        CHECK(dll);
        FIND(SHORT, exp_scaled, "_LExp", double *, double, SHORT);
        BYTE odd[10];
        memset(odd, 0x91, sizeof odd);
        double v = 0;
        memcpy(odd + 1, &v, 8);
        CHECK(exp_scaled((double *)(odd + 1), 3, -2) == -1);
        memcpy(&v, odd + 1, 8);
        CHECK(v == 0.75 && odd[0] == 0x91 && odd[9] == 0x91);
        if (i < 6)
            continue;
        BYTE input[18];
        memset(input, 0xc1, sizeof input);
        memcpy(input + 1, L" -125\x03a9", 14);
        PARSE(double, "d", L"1e999");
        PARSE(float, "f", L"1e70");
        PARSE(double, "ld", L"1e999");
        CHECK(input[0] == 0xc1 && input[15] == 0xc1);
    }
    puts("msvcp_wide ok");
    puts("PASS msvcp_wide");
    return 0;
}
