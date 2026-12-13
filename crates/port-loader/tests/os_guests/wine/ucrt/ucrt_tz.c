/* Guest-only TZ publication, epoch conversion and U.S. DST transitions. */
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

typedef struct {
    int sec, min, hour, day, mon, year, wday, yday, dst;
} calendar;
typedef struct {
    long long time;
    unsigned short msec;
    short timezone, daylight;
} timeb64;
_Static_assert(sizeof(calendar) == 36 && sizeof(timeb64) == 16, "Win64 time layout");

static int run(HMODULE u, int os) {
#define GET(name) (void *)GetProcAddress(u, os ? "_o_" name : name)
    void(__cdecl * refresh)(void) = GET("_tzset");
    int(__cdecl * west)(int *) = GET("_get_timezone");
    int(__cdecl * has_dst)(int *) = GET("_get_daylight");
    int(__cdecl * bias)(int *) = GET("_get_dstbias");
    int(__cdecl * name)(size_t *, char *, size_t, int) = GET("_get_tzname");
    int(__cdecl * convert)(calendar *, const long long *) = GET("_localtime64_s");
    int(__cdecl * gmt)(calendar *, const long long *) = GET("_gmtime64_s");
    int(__cdecl * now)(timeb64 *) = GET("_ftime64_s");
    long long(__cdecl * make)(calendar *) = GET("_mktime64");
    size_t(__cdecl * format)(char *, size_t, const char *, const calendar *) = GET("strftime");
#undef GET
    int(__cdecl * put)(const char *, const char *) = (void *)GetProcAddress(u, "_putenv_s");
    char *(__cdecl * get)(const char *) = (void *)GetProcAddress(u, "getenv");
    char **(__cdecl * names)(void) = (void *)GetProcAddress(u, "__tzname");
    CHECK(refresh && west && has_dst && bias && name && convert && gmt && now && make);
    CHECK(put && get && names && format);
    char prior[512] = {0}, text[80];
    const char *old = get("TZ");
    if (old) {
        CHECK(strlen(old) < sizeof(prior));
        memcpy(prior, old, strlen(old) + 1);
    }
    int init_west, init_dst;
    CHECK(!west(&init_west) && !has_dst(&init_dst));
    char **slots = names();
    CHECK(slots && slots[0] && slots[1]);
    char *standard = slots[0], *summer = slots[1];
    CHECK(!put("TZ", "EST5EDT"));
    refresh();
    int offset, active, dst;
    CHECK(!west(&offset) && offset == 18000);
    CHECK(!has_dst(&active) && active != 0);
    CHECK(!bias(&dst) && dst == -3600);
    CHECK(names() == slots && slots[0] == standard && slots[1] == summer);
    CHECK(!strcmp(standard, "EST") && !strcmp(summer, "EDT"));
    size_t needed;
    CHECK(!name(&needed, text, sizeof(text), 1) && needed == 4 && !strcmp(text, "EDT"));
    timeb64 current;
    CHECK(!now(&current) && current.timezone == 300);
    const long long season[][2] = {
        {1143961200, 1162101600}, {1173596400, 1194156000}, {1710054000, 1730613600}};
    for (unsigned i = 0; i < sizeof(season) / sizeof(*season); ++i) {
        long long start = season[i][0], end = season[i][1];
        const long long t[] = {start - 1, start, end - 1, end};
        const int h[] = {1, 3, 1, 1}, m[] = {59, 0, 59, 0}, is_dst[] = {0, 1, 1, 0};
        for (unsigned j = 0; j < 4; ++j) {
            calendar parts;
            CHECK(!convert(&parts, &t[j]));
            CHECK(parts.hour == h[j] && parts.min == m[j] && parts.sec == m[j] && parts.dst == is_dst[j]);
            CHECK(format(text, sizeof(text), "%Z %z", &parts) == 9);
            CHECK(!strcmp(text, is_dst[j] ? "EDT -0400" : "EST -0500"));
            CHECK(make(&parts) == t[j]);
        }
        calendar twice;
        CHECK(!convert(&twice, &end));
        twice.min = 30;
        twice.dst = 1;
        CHECK(make(&twice) == end - 1800);
        twice.dst = -1;
        CHECK(make(&twice) == end + 1800);
        calendar utc;
        CHECK(!gmt(&utc, &start) && utc.hour == 7 && utc.dst == 0);
    }
    CHECK(SetEnvironmentVariableA("TZ", "UTC0"));
    refresh();
    CHECK(!west(&offset) && offset == 18000);
    CHECK(!strcmp(get("TZ"), "EST5EDT"));
    CHECK(!put("TZ", "IST-05:30"));
    CHECK(!west(&offset) && offset == 18000);
    refresh();
    CHECK(!west(&offset) && offset == -19800);
    CHECK(!has_dst(&active) && !active);
    CHECK(!now(&current) && current.timezone == -330 && !current.daylight);
    CHECK(!name(&needed, text, sizeof(text), 1) && needed == 1 && !text[0]);
    const long long epoch = 0;
    calendar india;
    CHECK(!convert(&india, &epoch) && india.hour == 5 && india.min == 30 && !india.dst);
    CHECK(!make(&india));
    CHECK(format(text, sizeof(text), "%Z %z", &india) == 9 && !strcmp(text, "IST +0530"));
    CHECK(!put("TZ", "xxx+1:3:5zzz"));
    refresh();
    CHECK(!west(&offset) && offset == 3785);
    CHECK(!name(&needed, text, sizeof(text), 0) && needed == 4 && !strcmp(text, "xxx"));
    unsigned char *base = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(base);
    DWORD old_protect;
    CHECK(VirtualProtect(base + 0x1000, 0x1000, PAGE_NOACCESS, &old_protect));
    CHECK(!name((size_t *)(void *)(base + 3), (char *)base + 0xffc, 4, 1));
    CHECK(!memcmp(base + 0xffc, "zzz", 4));
    CHECK(name(&needed, (char *)base + 0xffd, 4, 1) == EFAULT);
    CHECK(west((int *)(void *)(base + 0xffd)) == EFAULT);
    CHECK(VirtualFree(base, 0, MEM_RELEASE));
    CHECK(!put("TZ", prior));
    refresh();
    CHECK(!west(&offset) && offset == init_west && !has_dst(&active) && active == init_dst);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    CHECK(u && !run(u, 0) && !run(u, 1));
    CHECK(FreeLibrary(u));
    puts("PASS ucrt_tz");
    return 0;
}
