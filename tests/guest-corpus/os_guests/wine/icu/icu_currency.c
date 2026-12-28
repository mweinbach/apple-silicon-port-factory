// Win64 guest for currency history, mixed XMM and stack arguments, and
// region-scoped registration as observed by number formatters.
#undef _WIN32_WINNT
#include "check.h"
#define API(ret, symbol, ...)                                                 \
    ret(__cdecl *symbol)(__VA_ARGS__) = (void *)GetProcAddress(icu, #symbol); \
    CHECK(symbol != NULL)

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu != NULL);
    API(int32_t, ucurr_countCurrencies, const char *, double, int32_t *);
    API(int32_t, ucurr_forLocaleAndDate, const char *, double, int32_t, WCHAR *, int32_t, int32_t *);
    API(int32_t, ucurr_forLocale, const char *, WCHAR *, int32_t, int32_t *);
    API(const void *, ucurr_register, const WCHAR *, const char *, int32_t *);
    API(int8_t, ucurr_unregister, const void *, int32_t *);
    API(void *, unum_open, int32_t, const WCHAR *, int32_t, const char *, void *, int32_t *);
    API(int32_t, unum_getTextAttribute, const void *, int32_t, WCHAR *, int32_t, int32_t *);
    API(void, unum_close, void *);
    const double euro_start = 915148800000.;
    int32_t error = 0;
    WCHAR code[4] = {0};
    CHECK(ucurr_countCurrencies("de_DE", euro_start - 1., &error) == 1);
    CHECK(ucurr_countCurrencies("de_DE", euro_start, &error) == 2);
    CHECK(ucurr_forLocaleAndDate("de_DE", euro_start, 1, code, 4, &error) == 3 && !wcscmp(code, L"EUR"));
    CHECK(ucurr_forLocaleAndDate("de_DE", euro_start, 2, code, 4, &error) == 3 && !wcscmp(code, L"DEM"));
    CHECK(ucurr_forLocaleAndDate("de_DE", euro_start, 1, code, 3, &error) == 0 && !wcscmp(code, L"DEM"));
    CHECK(error <= 0);
    const void *first = ucurr_register(L"EUR", "en_AU", &error);
    const void *second = ucurr_register(L"JPY", "fr_AU", &error);
    CHECK(first && second && first != second);
    CHECK(ucurr_forLocale("en_AU@currency=CAD", code, 4, &error) == 3 && !wcscmp(code, L"CAD"));
    CHECK(ucurr_forLocale("en_AU", code, 4, &error) == 3 && !wcscmp(code, L"JPY"));
    void *formatter = unum_open(2, NULL, 0, "en_AU", NULL, &error);
    CHECK(formatter && error <= 0);
    CHECK(ucurr_unregister(second, &error) == 1);
    CHECK(ucurr_forLocale("en_AU", code, 4, &error) == 3 && !wcscmp(code, L"EUR"));
    CHECK(ucurr_unregister(first, &error) == 1);
    CHECK(ucurr_forLocale("en_AU", code, 4, &error) == 3 && !wcscmp(code, L"AUD"));
    CHECK(unum_getTextAttribute(formatter, 5, code, 4, &error) == 3 && !wcscmp(code, L"JPY"));
    unum_close(formatter);
    CHECK(error <= 0);
    CHECK(FreeLibrary(icu));
    puts("icu_currency OK");
    puts("PASS icu_currency");
    return 0;
}
