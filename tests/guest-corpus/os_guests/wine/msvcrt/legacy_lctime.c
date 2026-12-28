#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>

typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, isdst;
} WinTm;

typedef struct {
    const char *n[43];
    uint32_t lcid;
    int calendar, refs;
    const wchar_t *w[43];
    char data[1];
} LegacyTable;

_Static_assert(sizeof(WinTm) == 36, "Win64 tm");
_Static_assert(offsetof(LegacyTable, lcid) == 344, "LCID");
_Static_assert(offsetof(LegacyTable, w) == 360, "wide offset");
_Static_assert(offsetof(LegacyTable, data) == 704, "data offset");

typedef void *(__cdecl *GetNames)(void);
typedef size_t(__cdecl *Format)(char *, size_t, const char *, const WinTm *, void *);
typedef char *(__cdecl *SetLocale)(int, const char *);
typedef void(__cdecl *Free)(void *);

int main(void) {
    HMODULE m = LoadLibraryW(L"msvcrt.dll");
    CHECK(m);
    GetNames get = (GetNames)(void *)GetProcAddress(m, "_Gettnames");
    Format format = (Format)(void *)GetProcAddress(m, "_Strftime");
    SetLocale set = (SetLocale)(void *)GetProcAddress(m, "setlocale");
    Free release = (Free)(void *)GetProcAddress(m, "free");
    CHECK(get && format && set && release);
    CHECK(set(5, "C"));
    LegacyTable *t = get();
    CHECK(t && t->lcid == 9 && t->calendar == 1 && t->refs == -1);
    const char *next = (const char *)t + offsetof(LegacyTable, data);
    for (size_t i = 0; i < 43; ++i) {
        CHECK(t->n[i] == next);
        next += strlen(next) + 1;
    }
    CHECK(!strcmp(t->n[0], "Sun") && !strcmp(t->n[42], "HH:mm:ss"));
    CHECK(t->w[27] && !wcscmp(t->w[27], L"February"));
    t->n[27] = "narrow";
    WinTm tm = {5, 4, 15, 29, 1, 128, 2, 59, 0};
    char buf[50];
    memset(buf, 0x5a, sizeof(buf));
    const char *expected = "narrow 02/29/28 15:04:05";
    size_t n = format(buf + 1, sizeof(buf) - 2, "%B %c", &tm, t);
    CHECK(n == strlen(expected) && !strcmp(buf + 1, expected));
    CHECK(buf[0] == 0x5a && buf[n + 2] == 0x5a);
    release(t);
    char odd[1 + 28 * sizeof(void *)] = {0};
    const char *month = "custom";
    memcpy(odd + 1 + 27 * sizeof(void *), &month, sizeof(month));
    CHECK(format(buf, ((size_t)1 << 32) + 2, "%B", &tm, odd + 1) == 6);
    CHECK(!strcmp(buf, "custom"));
    CHECK(format(buf, 6, "%B", &tm, odd + 1) == 0 && buf[0] == 0);
    CHECK(format(buf, 8, "literal", NULL, NULL) == 7 && !strcmp(buf, "literal"));
    puts("PASS legacy_lctime");
    return 0;
}
