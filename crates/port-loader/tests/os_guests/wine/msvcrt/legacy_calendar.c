// Versioned CRT clock validation and unaligned Win64 calendar outputs.
// Time conversions are read-only. No wall clock, timezone or locale changes.
#undef _WIN32_WINNT
#include "check.h"

typedef void(__cdecl *Handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Handler(__cdecl *Replace)(Handler);
typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, dst;
} Broken;
typedef Broken *(__cdecl *Tm32)(const int32_t *);
typedef int(__cdecl *Secure64)(Broken *, const int64_t *);
static volatile unsigned process, thread, bad;
static Tm32 nested;
static int *(__cdecl *error_slot)(void);
static void __cdecl direct(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++process;
    const int32_t when = 86400;
    Broken *tm = nested(&when);
    if (!tm || tm->year != 70 || tm->mday != 2 || tm->wday != 5)
        ++bad;
}
static void __cdecl local(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++thread;
}
#define GET(name) ((void *)GetProcAddress(lib, name))
#define FAILURE(expr, rc, callback)                          \
    do {                                                     \
        unsigned p = process, t = thread;                    \
        *error_slot() = 0;                                   \
        CHECK((expr));                                       \
        CHECK(*error_slot() == (rc));                        \
        CHECK(process == p + ((callback) && version < 140)); \
        CHECK(thread == t + ((callback) && version == 140)); \
        CHECK(!bad);                                         \
    } while (0)
static int exercise(HMODULE lib, unsigned version) {
    CHECK(lib);
    Secure64 gmtime64 = GET("_gmtime64_s"), localtime64 = GET("_localtime64_s");
    Tm32 gmtime32 = GET("_gmtime32");
    int(__cdecl * ftime32)(void *) = GET("_ftime32_s");
    int(__cdecl * ftime64)(void *) = GET("_ftime64_s");
    int(__cdecl * name)(size_t *, char *, size_t, int) = GET("_get_tzname");
    int(__cdecl * asc)(char *, size_t, const Broken *) = GET("asctime_s");
    int(__cdecl * ctime64)(char *, size_t, const int64_t *) = GET("_ctime64_s");
    int(__cdecl * wide32)(wchar_t *, size_t, const int32_t *) = GET("_wctime32_s");
    int(__cdecl * date)(char *, size_t) = GET("_strdate_s");
    int(__cdecl * clocktext)(wchar_t *, size_t) = GET("_wstrtime_s");
    CHECK(gmtime64 && localtime64 && gmtime32 && ftime32 && ftime64 && name && asc && ctime64 && wide32 &&
          date && clocktext);
    unsigned char packed[38], source[10], clockbuf[18], text[54];
    memset(source, 0, sizeof(source));
    memset(packed, 0xab, sizeof(packed));
    Broken *out = (void *)(packed + 1);
    int64_t *seconds = (void *)(source + 1);
    CHECK(!gmtime64(out, seconds));
    Broken epoch;
    memcpy(&epoch, out, sizeof(epoch));
    CHECK(epoch.year == 70 && epoch.mday == 1 && epoch.wday == 4 && !epoch.mon && !epoch.dst);
    char str[27];
    memset(str, 0x55, sizeof(str));
    CHECK(!asc(str, 26, out));
    CHECK(!strcmp(str, version == 140 ? "Thu Jan  1 00:00:00 1970\n" : "Thu Jan 01 00:00:00 1970\n"));
    CHECK(str[26] == 0x55);
    FAILURE(gmtime64(out, NULL) == 22, 22, version >= 80);
    for (unsigned i = 1; i < 37; ++i)
        CHECK(packed[i] == 0xff);
    CHECK(packed[0] == 0xab && packed[37] == 0xab);
    FAILURE(localtime64(NULL, NULL) == 22, 22, version >= 80);
    FAILURE(!gmtime32(NULL), 22, version >= 80);
    int64_t invalid = -1;
    FAILURE(localtime64(out, &invalid) == 22, 22, 0);
    FAILURE(ctime64(str, 26, &invalid) == 22, 22, 0);
    CHECK(!str[0]);
    invalid = -43200;
    CHECK(!gmtime64(out, &invalid));
    --invalid;
    FAILURE(gmtime64(out, &invalid) == 22, 22, 0);
    memset(clockbuf, 0xaf, sizeof(clockbuf));
    CHECK(!ftime32(clockbuf + 1));
    CHECK(clockbuf[0] == 0xaf && clockbuf[13] == 0xaf);
    CHECK(!ftime64(clockbuf + 1));
    CHECK(clockbuf[0] == 0xaf && clockbuf[17] == 0xaf);
    FAILURE(ftime64(NULL) == 22, 22, 1);
    FAILURE(asc(str, 26, NULL) == 22, 22, 1);
    CHECK(!str[0]);
    str[0] = 'Z';
    FAILURE(ctime64(str, 25, seconds) == 22, 22, 1);
    CHECK(str[0] == (version == 140 ? 0 : 'Z'));
    wchar_t *wide = (void *)(text + 1);
    int32_t negative = -1;
    memset(text, 0xfb, sizeof(text));
    FAILURE(wide32(wide, 26, &negative) == 22, 22, version < 140);
    CHECK(text[0] == 0xfb && !text[1] && !text[2] && text[3] == 0xfb);
    FAILURE(clocktext(wide, 8) == 34, 34, version >= 80);
    CHECK(!clocktext(wide, 9));
    CHECK(text[5] == ':' && text[11] == ':' && !text[17] && !text[18] && text[19] == 0xfb);
    FAILURE(date(str, 8) == 34, 34, version >= 80);
    CHECK(!str[0]);
    FAILURE(date(str, 0) == (version ? 22 : 34), version ? 22 : 34, version >= 80);
    size_t *length = (void *)(clockbuf + 1);
    memset(clockbuf, 0xff, sizeof(clockbuf));
    str[0] = 'Z';
    FAILURE(name(length, str, 10, 2) == 22, 22, version >= 80);
    size_t n;
    memcpy(&n, length, sizeof(n));
    CHECK(n == SIZE_MAX && str[0] == (version ? 0 : 'Z'));
    CHECK(!name(length, NULL, 0, 0));
    memcpy(&n, length, sizeof(n));
    CHECK(n > 0 && clockbuf[0] == 0xff && clockbuf[9] == 0xff);
    if (version) {
        int(__cdecl * zone)(long *) = GET("_get_timezone");
        CHECK(zone);
        FAILURE(zone(NULL) == 22, 22, 1);
    }
    return 0;
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"ucrtbase.dll");
    CHECK(lib);
    Replace global = GET("_set_invalid_parameter_handler"),
            tls = GET("_set_thread_local_invalid_parameter_handler");
    nested = GET("_gmtime32");
    error_slot = GET("_errno");
    CHECK(global && tls && nested && error_slot);
    Handler old = global(direct), saved = tls(local);
    CHECK(!exercise(LoadLibraryW(L"msvcrt.dll"), 0));
    CHECK(!exercise(LoadLibraryW(L"msvcr80.dll"), 80));
    CHECK(!exercise(LoadLibraryW(L"msvcr90.dll"), 90));
    CHECK(!exercise(LoadLibraryW(L"msvcr100.dll"), 100));
    CHECK(!exercise(LoadLibraryW(L"msvcr110.dll"), 110));
    CHECK(!exercise(LoadLibraryW(L"msvcr120.dll"), 120));
    CHECK(!exercise(lib, 140));
    CHECK(tls(saved) == local && global(old) == direct && process && thread && !bad);
    puts("legacy_calendar ok");
    puts("PASS legacy_calendar");
    return 0;
}
