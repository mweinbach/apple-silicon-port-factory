// Standalone Win64 guest. Resolve Windows icu.dll, including mixed FP and
// stack arguments. Compile with the port-loader/tests/os_guests include path.
#undef _WIN32_WINNT
#include "check.h"
#define LOAD(ret, name, ...)                                              \
    ret(__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(icu, #name); \
    CHECK(name != NULL)

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu != NULL);
    LOAD(void *, unumrf_openForSkeletonWithCollapseAndIdentityFallback, const WCHAR *, int32_t, int32_t,
         int32_t, const char *, void *, int32_t *);
    LOAD(void *, unumrf_openResult, int32_t *);
    LOAD(void, unumrf_formatDoubleRange, const void *, double, double, void *, int32_t *);
    LOAD(int32_t, unumrf_resultGetFirstDecimalNumber, const void *, char *, int32_t, int32_t *);
    LOAD(int32_t, unumrf_resultGetSecondDecimalNumber, const void *, char *, int32_t, int32_t *);
    LOAD(void, unumrf_closeResult, void *);
    LOAD(void, unumrf_close, void *);
    LOAD(void *, unum_open, int32_t, const WCHAR *, int32_t, const char *, void *, int32_t *);
    LOAD(void *, unum_parseToUFormattable, const void *, void *, const WCHAR *, int32_t, int32_t *,
         int32_t *);
    LOAD(void, unum_close, void *);
    LOAD(double, ufmt_getDouble, void *, int32_t *);
    LOAD(double, ufmt_getDate, const void *, int32_t *);
    LOAD(void, ufmt_close, void *);
    LOAD(int32_t, unum_formatDoubleForFields, const void *, double, WCHAR *, int32_t, void *, int32_t *);
    LOAD(void *, ufieldpositer_open, int32_t *);
    LOAD(int32_t, ufieldpositer_next, void *, int32_t *, int32_t *);
    LOAD(void, ufieldpositer_close, void *);
    LOAD(void *, unumf_openForSkeletonAndLocale, const WCHAR *, int32_t, const char *, int32_t *);
    LOAD(void *, unumf_openResult, int32_t *);
    LOAD(void, unumf_formatDouble, const void *, double, void *, int32_t *);
    LOAD(const void *, unumf_resultAsValue, const void *, int32_t *);
    LOAD(void, unumf_closeResult, void *);
    LOAD(void, unumf_close, void *);
    LOAD(const WCHAR *, ufmtval_getString, const void *, int32_t *, int32_t *);
    LOAD(int8_t, ufmtval_nextPosition, const void *, void *, int32_t *);
    LOAD(void *, ucfpos_open, int32_t *);
    LOAD(void, ucfpos_constrainField, void *, int32_t, int32_t, int32_t *);
    LOAD(void, ucfpos_getIndexes, const void *, int32_t *, int32_t *, int32_t *);
    LOAD(void, ucfpos_close, void *);
    LOAD(double, ucurr_getRoundingIncrement, const WCHAR *, int32_t *);
    LOAD(double, ucurr_getRoundingIncrementForUsage, const WCHAR *, int32_t, int32_t *);
    LOAD(int8_t, ucurr_isAvailable, const WCHAR *, double, double, int32_t *);
    LOAD(void *, uplrules_open, const char *, int32_t *);
    LOAD(int32_t, uplrules_select, const void *, double, WCHAR *, int32_t, int32_t *);
    LOAD(void, uplrules_close, void *);
    LOAD(int32_t, ulistfmt_format, const void *, const WCHAR *const *, const int32_t *, int32_t, WCHAR *,
         int32_t, int32_t *);
    LOAD(void *, ulistfmt_open, const char *, int32_t *);
    LOAD(void, ulistfmt_close, void *);
    int32_t e = 0;
    char ascii[32] = {0};
    void *range = unumrf_openForSkeletonWithCollapseAndIdentityFallback(L"precision-unlimited", -1, 0, 0,
                                                                        "en_US", NULL, &e);
    void *r = unumrf_openResult(&e);
    CHECK(range && r && e <= 0);
    unumrf_formatDoubleRange(range, 1.25, 42.5, r, &e);
    CHECK(unumrf_resultGetFirstDecimalNumber(r, ascii, 32, &e) == 4 && !strcmp(ascii, "1.25"));
    CHECK(unumrf_resultGetSecondDecimalNumber(r, ascii, 32, &e) == 4 && !strcmp(ascii, "42.5"));
    CHECK(e <= 0);
    unumrf_closeResult(r);
    unumrf_close(range);
    void *num = unum_open(1, NULL, 0, "en_US", NULL, &e);
    int32_t pos = 1;
    void *parsed = unum_parseToUFormattable(num, NULL, L"x1,234.5!", -1, &pos, &e);
    CHECK(parsed && pos == 8 && ufmt_getDouble(parsed, &e) == 1234.5 && e <= 0);
    CHECK(ufmt_getDate(parsed, &e) == 0.0 && e == 3);
    ufmt_close(parsed);
    e = 0;
    void *it = ufieldpositer_open(&e);
    WCHAR wide[32] = {0};
    CHECK(unum_formatDoubleForFields(num, 1234.5, wide, 32, it, &e) == 7);
    CHECK(!wcscmp(wide, L"1,234.5"));
    int32_t start = -1, end = -1;
    CHECK(ufieldpositer_next(it, &start, &end) >= 0 && end > start);
    ufieldpositer_close(it);
    unum_close(num);
    void *fmt = unumf_openForSkeletonAndLocale(L".00 group-off", -1, "en_US", &e);
    void *result = unumf_openResult(&e);
    CHECK(fmt && result && e <= 0);
    unumf_formatDouble(fmt, 2.25, result, &e);
    const void *view = unumf_resultAsValue(result, &e);
    int32_t length = 0;
    const WCHAR *display = ufmtval_getString(view, &length, &e);
    CHECK(display && length == 4 && !memcmp(display, L"2.25", 8) && e <= 0);
    void *field = ucfpos_open(&e);
    CHECK(field && e <= 0);
    ucfpos_constrainField(field, 2, 1, &e);
    CHECK(ufmtval_nextPosition(view, field, &e) == 1);
    ucfpos_getIndexes(field, &start, &end, &e);
    CHECK(start == 2 && end == 4 && e <= 0);
    CHECK(ufmtval_nextPosition(view, field, &e) == 0 && e <= 0);
    ucfpos_close(field);
    unumf_closeResult(result);
    unumf_close(fmt);
    e = 0;
    CHECK(ucurr_getRoundingIncrement(L"USD", &e) == 0.0 && e <= 0);
    CHECK(ucurr_getRoundingIncrementForUsage(L"CHF", 1, &e) == 0.05);
    CHECK(ucurr_isAvailable(L"USD", 1600000000000., 1600000000000., &e) == 1);
    void *rules = uplrules_open("en", &e);
    CHECK(rules && uplrules_select(rules, 1.0, wide, 32, &e) == 3 && !wcscmp(wide, L"one"));
    CHECK(uplrules_select(rules, 1.5, NULL, 0, &e) == 5 && e == 15);
    uplrules_close(rules);
    e = 0;
    void *list = ulistfmt_open("en_US", &e);
    const WCHAR *items[2] = {L"A", L"B"};
    union {
        uint64_t aligned;
        unsigned char raw[68];
    } odd;
    memset(&odd, 0x5a, sizeof(odd));
    CHECK(ulistfmt_format(list, items, NULL, 2, (WCHAR *)(odd.raw + 1), 32, &e) == 7);
    CHECK(e <= 0 && !memcmp(odd.raw + 1, L"A and B", 16) && odd.raw[0] == 0x5a && odd.raw[17] == 0x5a);
    CHECK(ulistfmt_format(list, NULL, NULL, 2, wide, 32, &e) == -1 && e == 1);
    ulistfmt_close(list);
    CHECK(FreeLibrary(icu));
    puts("icu_numbers OK");
    puts("PASS icu_numbers");
    return 0;
}
