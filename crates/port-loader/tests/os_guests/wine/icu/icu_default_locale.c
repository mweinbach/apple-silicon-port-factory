// Exercise the guest default across icu.dll, icuuc.dll and icuin.dll.
// No external locale or resource files are needed.
#undef _WIN32_WINNT
#include "check.h"

#define ICU_BIND(module, result, symbol, ...)                                       \
    result(__cdecl *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

static int32_t read_i32(const void *src) {
    int32_t value;
    memcpy(&value, src, sizeof(value));
    return value;
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    HMODULE common = LoadLibraryW(L"icuuc.dll");
    HMODULE intl = LoadLibraryW(L"icuin.dll");
    CHECK(icu && common && intl);
    ICU_BIND(common, const char *, uloc_getDefault, void);
    ICU_BIND(icu, void, uloc_setDefault, const char *, int32_t *);
    ICU_BIND(common, int32_t, uloc_forLanguageTag, const char *, char *, int32_t, int32_t *, int32_t *);
    ICU_BIND(icu, int32_t, uloc_getLanguage, const char *, char *, int32_t, int32_t *);
    ICU_BIND(common, const char *, uloc_getISO3Country, const char *);
    ICU_BIND(common, void *, ucasemap_open, const char *, uint32_t, int32_t *);
    ICU_BIND(icu, void, ucasemap_close, void *);
    ICU_BIND(icu, const char *, ucasemap_getLocale, const void *);
    ICU_BIND(common, int32_t, u_strToUpper, WCHAR *, int32_t, const WCHAR *, int32_t, const char *,
             int32_t *);
    ICU_BIND(common, int32_t, ucurr_forLocale, const char *, WCHAR *, int32_t, int32_t *);
    ICU_BIND(intl, void *, unum_open, int32_t, const WCHAR *, int32_t, const char *, void *, int32_t *);
    ICU_BIND(icu, const char *, unum_getLocaleByType, const void *, int32_t, int32_t *);
    ICU_BIND(intl, void, unum_close, void *);
    ICU_BIND(icu, void, u_cleanup, void);

    uint64_t err_bytes = 0, parsed_bytes = 0;
    int32_t *err = (void *)((uint8_t *)&err_bytes + 1);
    int32_t *parsed = (void *)((uint8_t *)&parsed_bytes + 1);
    char name[24] = "?????";
    CHECK(uloc_forLanguageTag("tr-TR-!", name, 3, parsed, err) == 5);
    CHECK(read_i32(err) == 15 && read_i32(parsed) == 5 && !memcmp(name, "tr_??", 5));
    const char *initial = uloc_getDefault();
    CHECK(initial != NULL);
    uloc_setDefault("tr-tr", err);
    CHECK(read_i32(err) == 15 && !strcmp(uloc_getDefault(), initial));
    err_bytes = 0;
    uloc_setDefault("tr-tr", err);
    const char *turkish = uloc_getDefault();
    CHECK(read_i32(err) == 0 && turkish && !strcmp(turkish, "tr_TR"));
    CHECK(!strcmp(uloc_getISO3Country(NULL), "TUR"));
    CHECK(uloc_getLanguage(NULL, name, sizeof(name), err) == 2 && !strcmp(name, "tr"));
    void *map = ucasemap_open(NULL, 0, err);
    CHECK(map && read_i32(err) <= 0 && !strcmp(ucasemap_getLocale(map), "tr_TR"));
    uint8_t text[12];
    memset(text, 0xee, sizeof(text));
    WCHAR *out = (WCHAR *)(text + 1);
    CHECK(u_strToUpper(out, 4, L"i", 1, NULL, err) == 1);
    CHECK(read_i32(err) <= 0 && !memcmp(out, L"\x0130", 4));
    CHECK(u_strToUpper(out, 4, L"i", 1, "", err) == 1);
    CHECK(read_i32(err) <= 0 && !memcmp(out, L"I", 4));

    uloc_setDefault("fr-fr", err);
    CHECK(!strcmp(uloc_getDefault(), "fr_FR") && !strcmp(turkish, "tr_TR"));
    CHECK(!strcmp(ucasemap_getLocale(map), "tr_TR"));
    CHECK(ucurr_forLocale(NULL, out, 4, err) == 3);
    CHECK(!memcmp(out, L"EUR", 8) && text[0] == 0xee && text[9] == 0xee);
    void *number = unum_open(1, NULL, 0, NULL, NULL, err);
    CHECK(number && read_i32(err) <= 0);
    CHECK(!strcmp(unum_getLocaleByType(number, 1, err), "fr_FR"));
    unum_close(number);
    ucasemap_close(map);
    u_cleanup();
    CHECK(!strcmp(uloc_getDefault(), "fr_FR"));
    uloc_setDefault(NULL, err);
    CHECK(read_i32(err) <= 0 && !strcmp(uloc_getDefault(), initial));
    CHECK(!strcmp(turkish, "tr_TR"));
    CHECK(FreeLibrary(intl) && FreeLibrary(common) && FreeLibrary(icu));
    puts("PASS icu_default_locale");
    return 0;
}
