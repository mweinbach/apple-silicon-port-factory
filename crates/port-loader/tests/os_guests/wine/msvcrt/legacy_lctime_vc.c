#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, isdst;
} WinTm;
typedef void *(__cdecl *GetNames)(void);
typedef size_t(__cdecl *Format)(char *, size_t, const char *, const WinTm *, void *);
typedef char *(__cdecl *SetLocale)(int, const char *);
typedef void(__cdecl *Free)(void *);
typedef int(__cdecl *Scan)(const wchar_t *, size_t, const wchar_t *, void *, ...);

static int check_vc(const wchar_t *dll, unsigned version) {
    HMODULE m = LoadLibraryW(dll);
    CHECK(m);
    GetNames get = (GetNames)(void *)GetProcAddress(m, "_Gettnames");
    Format format = (Format)(void *)GetProcAddress(m, "_Strftime");
    SetLocale set = (SetLocale)(void *)GetProcAddress(m, "setlocale");
    Free release = (Free)(void *)GetProcAddress(m, "free");
    Scan scan = (Scan)(void *)GetProcAddress(m, "_snwscanf_s_l");
    CHECK(get && format && set && release && scan);
    CHECK(set(5, "C"));
    unsigned char *table = get();
    CHECK(table);
    const char **names = (const char **)table;
    CHECK(!strcmp(names[0], "Sun") && !strcmp(names[27], "February"));
    if (version < 110) {
        const char *next = (const char *)table + (version == 100 ? 704 : 356);
        for (unsigned i = 0; i < 43; ++i) {
            CHECK(names[i] == next);
            next += strlen(next) + 1;
        }
        uint32_t prefix[3];
        memcpy(prefix, table + 344, sizeof(prefix));
        CHECK(prefix[0] == 9 && prefix[1] == 1 && prefix[2] == UINT32_MAX);
    }
    names[27] = "narrow";
    if (version >= 100) {
        const wchar_t **wide = (const wchar_t **)(table + (version == 100 ? 360 : 352));
        CHECK(!wcscmp(wide[27], L"February"));
        wide[27] = L"wide";
    }
    WinTm tm = {5, 4, 15, 29, 1, 128, 2, 59, 0};
    char out[64];
    const char *expected = version < 100 ? "narrow 2028" : "wide 2028";
    CHECK(format(out, sizeof(out), "%B %Y", &tm, table) == strlen(expected));
    CHECK(!strcmp(out, expected));
    release(table);
    wchar_t word[4] = {0, 0, 0, 0x1234};
    int number = 0;
    CHECK(scan(L"ok 128!", 6, L"%2s %d", NULL, word, 3u, &number) == 2);
    CHECK(!wcscmp(word, L"ok") && word[3] == 0x1234 && number == 128);
    return 0;
}

int main(void) {
    CHECK(!check_vc(L"msvcr80.dll", 80));
    CHECK(!check_vc(L"msvcr90.dll", 90));
    CHECK(!check_vc(L"msvcr100.dll", 100));
    CHECK(!check_vc(L"msvcr110.dll", 110));
    puts("PASS legacy_lctime_vc");
    return 0;
}
