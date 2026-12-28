// Exercise full-width ticks, the ninth Win64 slot, odd UTF-16 destinations
// and UDate/offset doubles in XMM1 and XMM2 through resolved entry points.
#undef _WIN32_WINNT
#include "check.h"
#define ICU_BIND(ret, symbol, ...)                                            \
    ret(__cdecl *symbol)(__VA_ARGS__) = (void *)GetProcAddress(icu, #symbol); \
    CHECK(symbol != NULL)

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu);
    ICU_BIND(int64_t, utmscale_fromInt64, int64_t, int, int *);
    ICU_BIND(int64_t, utmscale_toInt64, int64_t, int, int *);
    ICU_BIND(void *, udatpg_open, const char *, int *);
    ICU_BIND(int, udatpg_replaceFieldTypesWithOptions, void *, const WCHAR *, int, const WCHAR *, int, int,
             WCHAR *, int, int *);
    ICU_BIND(void, udatpg_close, void *);
    ICU_BIND(int, ucal_getTimeZoneIDForWindowsID, const WCHAR *, int, const char *, WCHAR *, int, int *);
    ICU_BIND(void *, udtitvfmt_open, const char *, const WCHAR *, int, const WCHAR *, int, int *);
    ICU_BIND(int, udtitvfmt_format, const void *, double, double, WCHAR *, int, void *, int *);
    ICU_BIND(void, udtitvfmt_close, void *);
    ICU_BIND(void *, ureldatefmt_open, const char *, void *, int, int, int *);
    ICU_BIND(int, ureldatefmt_format, const void *, double, int, WCHAR *, int, int *);
    ICU_BIND(void *, ureldatefmt_openResult, int *);
    ICU_BIND(void, ureldatefmt_formatNumericToResult, const void *, double, int, void *, int *);
    ICU_BIND(const void *, ureldatefmt_resultAsValue, const void *, int *);
    ICU_BIND(const WCHAR *, ufmtval_getString, const void *, int *, int *);
    ICU_BIND(void, ureldatefmt_closeResult, void *);
    ICU_BIND(void, ureldatefmt_close, void *);

    int err = 0;
    int64_t seconds = 0x100000123LL;
    int64_t ticks = utmscale_fromInt64(seconds, 1, &err);
    CHECK(ticks == 621355968000000000LL + 10000000LL * seconds && err == 0);
    CHECK(utmscale_toInt64(ticks, 1, &err) == seconds && err == 0);

    BYTE storage[132];
    WCHAR *out = (WCHAR *)(storage + 1);
    memset(storage, 0xa5, sizeof(storage));
    int n = ucal_getTimeZoneIDForWindowsID(L"Eastern Standard Time", -1, "US", out, 64, &err);
    CHECK(err <= 0 && n == 16 && !memcmp(out, L"America/New_York", 34));
    CHECK(storage[0] == 0xa5 && storage[35] == 0xa5);
    void *pg = udatpg_open("en_US", &err);
    CHECK(pg && err <= 0);
    n = udatpg_replaceFieldTypesWithOptions(pg, L"yyyy-MM-dd", -1, L"yMMMMdd", -1, 0xffff, out, 64, &err);
    CHECK(n == 9 && err <= 0 && !memcmp(out, L"y-MMMM-dd", 20));
    udatpg_close(pg);

    void *interval = udtitvfmt_open("en_US", L"yMMMd", -1, L"UTC", -1, &err);
    CHECK(interval && err <= 0);
    n = udtitvfmt_format(interval, 0.0, 86400000.0, out, 64, NULL, &err);
    CHECK(n >= 12 && n < 64 && err <= 0 && !memcmp(out, L"Jan 1", 10));
    CHECK(!memcmp(storage + 1 + 2 * (n - 7), L"2, 1970", 16));
    udtitvfmt_close(interval);

    void *relative = ureldatefmt_open("en_US", NULL, 0, 0x100, &err);
    CHECK(relative && err <= 0);
    n = ureldatefmt_format(relative, 1.0, 4, NULL, 0, &err);
    CHECK(n == 8 && err == 15);
    err = 0;
    n = ureldatefmt_format(relative, 1.0, 4, out, 64, &err);
    CHECK(n == 8 && err <= 0 && !memcmp(out, L"tomorrow", 18));
    void *result = ureldatefmt_openResult(&err);
    CHECK(result && err <= 0);
    ureldatefmt_formatNumericToResult(relative, 1.5, 4, result, &err);
    const void *value = ureldatefmt_resultAsValue(result, &err);
    CHECK(value && err <= 0);
    const WCHAR *text = ufmtval_getString(value, &n, &err);
    CHECK(text && n == 11 && err <= 0 && !memcmp(text, L"in 1.5 days", 22));
    ureldatefmt_closeResult(result);
    ureldatefmt_close(relative);
    CHECK(FreeLibrary(icu));
    puts("PASS icu_dates");
    return 0;
}
