// Win64 ICU export resolution, 64-bit offsets, guest callbacks and unaligned output.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, name, ...)                                              \
    result(__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(icu, #name); \
    CHECK(name != NULL)

typedef int8_t(__cdecl *Progress)(const void *, int64_t);
static int8_t __cdecl stop_find(const void *context, int64_t index) {
    *(int64_t *)context = index;
    return 0;
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu != NULL);
    BIND(void *, uregex_open, const WCHAR *, int, unsigned, void *, int *);
    BIND(void, uregex_setText, void *, const WCHAR *, int, int *);
    BIND(int8_t, uregex_find64, void *, int64_t, int *);
    BIND(int64_t, uregex_start64, void *, int, int *);
    BIND(int, uregex_group, void *, int, WCHAR *, int, int *);
    BIND(int, uregex_replaceAll, void *, const WCHAR *, int, WCHAR *, int, int *);
    BIND(int, uregex_split, void *, WCHAR *, int, int *, WCHAR **, int, int *);
    BIND(void, uregex_setFindProgressCallback, void *, Progress, const void *, int *);
    BIND(void, uregex_getFindProgressCallback, void *, Progress *, const void **, int *);
    BIND(void, uregex_close, void *);
    BIND(void *, utext_openUTF8, void *, const char *, int64_t, int *);
    BIND(void *, utext_close, void *);
    BIND(int, utext_next32, void *);
    BIND(int64_t, utext_getNativeIndex, const void *);
    BIND(void *, ubrk_open, int, const char *, const WCHAR *, int, int *);
    BIND(void, ubrk_setUText, void *, void *, int *);
    BIND(void *, ubrk_clone, const void *, int *);
    BIND(int, ubrk_next, void *);
    BIND(void, ubrk_close, void *);

    int err = 0;
    void *re = uregex_open(L"([0-9]+)", -1, 0, NULL, &err);
    CHECK(re && !err);
    BYTE input[32], buffer[64], status[8];
    memcpy(input + 1, L"x12z", sizeof(L"x12z"));
    uregex_setText(re, (const WCHAR *)(input + 1), -1, &err);
    CHECK(!err && !uregex_find64(re, (int64_t)1 << 32, &err) && err == 8);
    err = 0;
    CHECK(uregex_find64(re, 0, &err) && uregex_start64(re, 1, &err) == 1);
    CHECK(uregex_group(re, 1, NULL, 0, &err) == 2 && err == 15);
    memset(buffer, 0x7e, sizeof(buffer));
    memset(status, 0, sizeof(status));
    CHECK(uregex_group(re, 1, (WCHAR *)(buffer + 1), 3, (int *)(status + 1)) == 2);
    memcpy(&err, status + 1, sizeof(err));
    CHECK(!err && !memcmp(buffer + 1, L"12", sizeof(L"12")) && buffer[7] == 0x7e);
    CHECK(uregex_replaceAll(re, L"[$1]", -1, (WCHAR *)(buffer + 1), 31, &err) == 6);
    CHECK(!err && !memcmp(buffer + 1, L"x[12]z", sizeof(L"x[12]z")));
    WCHAR *fields[4] = {0};
    int needed = 0;
    CHECK(uregex_split(re, (WCHAR *)(buffer + 1), 31, &needed, fields, 4, &err) == 3);
    CHECK(!err && needed == 7 && fields[1] == (WCHAR *)(buffer + 5) && !fields[3]);
    CHECK(!memcmp(fields[1], L"12", sizeof(L"12")));
    uregex_close(re);

    re = uregex_open(L".Z", -1, 0, NULL, &err);
    CHECK(re && !err);
    uregex_setText(re, L"abcdef", -1, &err);
    int64_t stopped = 0;
    uregex_setFindProgressCallback(re, stop_find, &stopped, &err);
    Progress progress = NULL;
    const void *context = NULL;
    uregex_getFindProgressCallback(re, &progress, &context, &err);
    CHECK(!err && progress == stop_find && context == &stopped);
    CHECK(!uregex_find64(re, 0, &err) && err == 0x10313 && stopped == 1);
    uregex_close(re);

    err = 0;
    void *ut = utext_openUTF8(NULL, "\xc3\xa9\xf0\x9f\xa4\x94!", -1, &err);
    CHECK(ut && !err && utext_next32(ut) == 0xe9 && utext_getNativeIndex(ut) == 2);
    CHECK(utext_next32(ut) == 0x1f914 && utext_getNativeIndex(ut) == 6);
    void *bi = ubrk_open(0, "en", NULL, 0, &err);
    CHECK(bi && err <= 0);
    ubrk_setUText(bi, ut, &err);
    CHECK(err <= 0 && !utext_close(ut) && ubrk_next(bi) == 2);
    void *clone = ubrk_clone(bi, &err);
    ubrk_close(bi);
    CHECK(clone && err <= 0 && ubrk_next(clone) == 6 && ubrk_next(clone) == 7);
    ubrk_close(clone);
    CHECK(FreeLibrary(icu));
    puts("PASS icu_regex");
    return 0;
}
