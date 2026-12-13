#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, isdst;
} WinTm;
typedef size_t(__cdecl *FormatA)(char *, size_t, const char *, const WinTm *);
typedef size_t(__cdecl *FormatW)(wchar_t *, size_t, const wchar_t *, const WinTm *);
typedef size_t(__cdecl *FormatLocaleA)(char *, size_t, const char *, const WinTm *, void *);
typedef size_t(__cdecl *FormatLocaleW)(wchar_t *, size_t, const wchar_t *, const WinTm *, void *);
typedef char *(__cdecl *SetLocale)(int, const char *);
typedef void *(__cdecl *CreateLocale)(int, const char *);
typedef void(__cdecl *FreeLocale)(void *);
typedef void(__cdecl *Handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Handler(__cdecl *SetHandler)(Handler);

static volatile unsigned calls;
static void __cdecl on_invalid(const wchar_t *exp, const wchar_t *func, const wchar_t *file, unsigned line,
                               uintptr_t arg) {
    (void)exp;
    (void)func;
    (void)file;
    (void)line;
    (void)arg;
    ++calls;
}

#define RESOLVE(type, name) ((type)(void *)GetProcAddress(m, name))
static int check_crt(const wchar_t *dll, int version) {
    HMODULE m = LoadLibraryW(dll);
    CHECK(m);
    FormatA narrow = RESOLVE(FormatA, "strftime");
    FormatW wide = RESOLVE(FormatW, "wcsftime");
    SetLocale set = RESOLVE(SetLocale, "setlocale");
    CHECK(narrow && wide && set);
    CHECK(set(0, "C"));
    WinTm tm = {5, 4, 15, 29, 1, 128, 2, 59, 0};
    char out[65];
    wchar_t w[65];
    memset(out, '!', sizeof(out));
    memset(w, 0x55, sizeof(w));
    CHECK(narrow(out, 18, "%c", &tm) == 17);
    CHECK(!strcmp(out, "02/29/28 15:04:05") && out[18] == '!');
    CHECK(wide(w, 18, L"%c", &tm) == 17);
    CHECK(!wcscmp(w, L"02/29/28 15:04:05") && w[18] == 0x5555);
    CHECK(wide(w, 17, L"%c", &tm) == 0 && !w[0]);
    if (version < 0)
        return 0;
    CreateLocale create = RESOLVE(CreateLocale, "_create_locale");
    FreeLocale release = RESOLVE(FreeLocale, "_free_locale");
    FormatLocaleW wloc = RESOLVE(FormatLocaleW, "_wcsftime_l");
    CHECK(create && release && wloc);
    void *german = create(0, "de-DE");
    CHECK(german);
    tm.mon = 2;
    CHECK(wloc(w, 5, L"%B", &tm, german) == 4);
    CHECK(!wcscmp(w, L"M\x00e4rz"));
    if (version >= 80) {
        FormatLocaleA loc = RESOLVE(FormatLocaleA, "_strftime_l");
        SetHandler install = RESOLVE(SetHandler, "_set_invalid_parameter_handler");
        CHECK(loc && install);
        CHECK(loc(out, 5, "%B", &tm, german) == 4);
        CHECK(!memcmp(out, "M\xe4rz", 5));
        calls = 0;
        Handler saved = install(on_invalid);
        size_t invalid = narrow(out, 64, "%F", &tm);
        install(saved);
        CHECK(!invalid && !out[0] && calls == 1);
    }
    release(german);
    CHECK(narrow(out, 6, "%B", &tm) == 5 && !strcmp(out, "March"));
    if (version >= 110) {
        FormatLocaleW custom = RESOLVE(FormatLocaleW, "_Wcsftime");
        CHECK(custom);
        const wchar_t *month = L"\x6625\xd83c\xdf38";
        unsigned char table[705] = {0};
        memcpy(table + 1 + 352 + 28 * 8, &month, 8);
        CHECK(custom(w, 4, L"%B", &tm, table + 1) == 3 && !wcscmp(w, month));
    }
    return 0;
}

int main(void) {
    CHECK(!check_crt(L"crtdll.dll", -1));
    CHECK(!check_crt(L"msvcrt.dll", 0));
    CHECK(!check_crt(L"msvcr80.dll", 80));
    CHECK(!check_crt(L"msvcr90.dll", 90));
    CHECK(!check_crt(L"msvcr100.dll", 100));
    CHECK(!check_crt(L"msvcr110.dll", 110));
    CHECK(!check_crt(L"msvcr120.dll", 120));
    puts("PASS legacy_strftime");
    return 0;
}
