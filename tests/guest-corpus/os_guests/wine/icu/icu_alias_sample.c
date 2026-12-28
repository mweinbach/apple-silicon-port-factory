#undef _WIN32_WINNT
#include "check.h"
// Each synthesized PE image owns guest-callable trampolines. The same
// native function can have a different address in a second module.
#define LOAD(dll, result, local, symbol, ...)                                   \
    result(__cdecl *local)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(local != NULL)
typedef void(__cdecl *Action)(const void *, void *, const WCHAR *, int, int, int, int *);
static int typed_checks(HMODULE core, HMODULE uc, HMODULE in) {
    LOAD(core, int, upper1, u_strToUpper, WCHAR *, int, const WCHAR *, int, const char *, int *);
    LOAD(uc, int, upper2, u_strToUpper, WCHAR *, int, const WCHAR *, int, const char *, int *);
    WCHAR out1[9] = {0}, out2[9] = {0};
    int err = 0;
    CHECK(upper1(out1, 9, L"stra\u00dfe", -1, "de", &err) == 7 && err <= 0);
    CHECK(upper2(out2, 9, L"stra\u00dfe", -1, "de", &err) == 7 && err <= 0);
    CHECK(!memcmp(out1, out2, sizeof(out1)) && !memcmp(out1, L"STRASSE", 16));

    // Transfer an object and a callback through the two ICUUC images.
    LOAD(uc, void *, open1, ucnv_open, const char *, int *);
    LOAD(core, void, set, ucnv_setFromUCallBack, void *, Action, const void *, Action *, const void **,
         int *);
    LOAD(uc, void, get, ucnv_getFromUCallBack, const void *, Action *, const void **);
    LOAD(uc, int, convert, ucnv_fromUChars, void *, char *, int, const WCHAR *, int, int *);
    LOAD(core, void, close1, ucnv_close, void *);
    LOAD(uc, void, escape, UCNV_FROM_U_CALLBACK_ESCAPE, const void *, void *, const WCHAR *, int, int, int,
         int *);
    void *converter = open1("US-ASCII", &err);
    CHECK(converter && err <= 0);
    set(converter, escape, NULL, NULL, NULL, &err);
    CHECK(err <= 0);
    Action received = NULL;
    const void *ctx = (void *)1;
    get(converter, &received, &ctx);
    CHECK(received == escape && !ctx);
    char out[16] = {0};
    CHECK(convert(converter, out, 16, L"A\u2603B", 3, &err) == 8);
    CHECK(err <= 0 && !memcmp(out, "A%U2603B", 9));
    close1(converter);

    // Share an ICUIN calendar, setting and retrieving fractional time
    // through both floating-point bridges.
    LOAD(in, void *, cal_open, ucal_open, const WCHAR *, int, const char *, int, int *);
    LOAD(in, void, set_millis1, ucal_setMillis, void *, double, int *);
    LOAD(core, void, set_millis2, ucal_setMillis, void *, double, int *);
    LOAD(core, double, get_millis1, ucal_getMillis, const void *, int *);
    LOAD(in, double, get_millis2, ucal_getMillis, const void *, int *);
    LOAD(core, void, cal_close, ucal_close, void *);
    err = 0;
    void *cal = cal_open(L"UTC", 3, "en_US", 1, &err);
    CHECK(cal && err <= 0);
    set_millis1(cal, 12345678.25, &err);
    CHECK(get_millis1(cal, &err) == 12345678.25 && err <= 0);
    set_millis2(cal, -123456.5, &err);
    CHECK(get_millis2(cal, &err) == -123456.5 && err <= 0);
    cal_close(cal);
    err = 0;
    (void)get_millis2(cal, &err);
    CHECK(err == 1);
    return 0;
}

static int resolve(HMODULE owner, HMODULE alias, const char *name, size_t expected) {
    size_t count = 0;
    while (*name) {
        FARPROC a = GetProcAddress(owner, name);
        FARPROC b = GetProcAddress(alias, name);
        if (!a || !b || a != GetProcAddress(owner, name) || b != GetProcAddress(alias, name)) {
            fprintf(stderr, "ICU alias mismatch at %s %p %p\n", name, (void *)a, (void *)b);
            return 1;
        }
        ++count;
        name += strlen(name) + 1;
    }
    CHECK(count == expected);
    return 0;
}
int main(void) {
    HMODULE core = LoadLibraryW(L"icu.dll");
    HMODULE uc = LoadLibraryW(L"ICUUC.DLL");
    HMODULE in = LoadLibraryW(L"Icuin.dll");
    CHECK(core && uc && in);
    CHECK(resolve(core, uc, "u_strToUpper\0ucnv_setFromUCallBack\0UCNV_FROM_U_CALLBACK_ESCAPE\0", 3) == 0);
    CHECK(resolve(core, in, "ucal_open\0ucal_setMillis\0ucal_getMillis\0", 3) == 0);
    CHECK(resolve(core, core, "u_getIntPropertyMap\0ubrk_clone\0", 2) == 0);
    CHECK(typed_checks(core, uc, in) == 0);
    const char *invalid[] = {"_u_strToUpper@24", "u_strToUpper_69", "U_strToUpper",
                             "?getLanguage@Locale@icu_69@@QEBAPEBDXZ"};
    for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i) {
        CHECK(GetProcAddress(uc, invalid[i]) == NULL);
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
    }
    puts("PASS icu_alias_sample");
    return 0;
}
