#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <limits.h>
#define GET(name) (void *)GetProcAddress(u, name)
typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, dst;
} calendar;
typedef struct {
    const char *a[43];
    unsigned caltype;
    int refs;
    const wchar_t *w[43], *label;
} time_names;
_Static_assert(sizeof(calendar) == 36 && sizeof(time_names) == 704, "UCRT ABI");
typedef size_t(__cdecl *a_fmt)(char *, size_t, const char *, const calendar *);
typedef size_t(__cdecl *w_fmt)(wchar_t *, size_t, const wchar_t *, const calendar *);
typedef size_t(__cdecl *a_pic)(char *, size_t, const char *, const calendar *, time_names *);
typedef size_t(__cdecl *w_pic)(wchar_t *, size_t, const wchar_t *, const calendar *, time_names *);
typedef void(__cdecl *handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static volatile unsigned invalids;
static void __cdecl invalid(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++invalids;
}
static int run(HMODULE u) {
    a_fmt narrow[] = {GET("strftime"), GET("_o_strftime")};
    w_fmt wide[] = {GET("wcsftime"), GET("_o_wcsftime")};
    a_pic picture = GET("_o__Strftime");
    w_pic wpicture = GET("_Wcsftime");
    time_names *(__cdecl * snapshot)(void) = GET("_o__W_Gettnames");
    void(__cdecl * release)(void *) = GET("free");
    int *(__cdecl * status)(void) = GET("_errno");
    handler(__cdecl * set)(handler) = GET("_set_thread_local_invalid_parameter_handler");
    CHECK(narrow[0] && narrow[1] && wide[0] && wide[1] && picture && wpicture && snapshot);
    CHECK(release && status && set);
    const calendar epoch = {0, 0, 0, 1, 0, 70, 4, 0, 0};
    const calendar early = {0, 0, 0, 2, 0, -1893, 2, 1, 0};
    const calendar jan = {60, 59, 23, 1, 0, 121, 5, 0, 0};
    const calendar bad = {3, 2, 1, INT_MIN, INT_MAX, INT_MAX, INT_MAX, INT_MIN, 0};
    char text[256];
    unsigned char out[514];
    wchar_t *odd = (wchar_t *)(void *)(out + 1);
    unsigned char cal[38];
    memset(cal, 0xaa, sizeof(cal));
    memcpy(cal + 1, &early, sizeof(early));
    const calendar *odd_tm = (const calendar *)(const void *)(cal + 1);
    int *e = status();
    handler saved = set(invalid);
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(narrow[i](text, sizeof(text), "%c", &epoch) == 24);
        CHECK(!strcmp(text, "Thu Jan  1 00:00:00 1970"));
        CHECK(narrow[i](text, sizeof(text), "%#D|%#F|%#R|%#r", &epoch));
        CHECK(!strcmp(text, "1/1/70|1970-1-1|0:0|12:0:0 AM"));
        CHECK(narrow[i](text, sizeof(text), "%Y|%#Y|%G|%#G|%g", odd_tm));
        CHECK(!strcmp(text, "0007|7|0007|0007|07"));
        CHECK(narrow[i](text, sizeof(text), "%G-W%OV-%Ou %OX", &jan));
        CHECK(!strcmp(text, "2020-W53-5 23:59:60"));
        CHECK(narrow[i](text, sizeof(text), "%X", &bad) == 8 && !strcmp(text, "01:02:03"));
        CHECK(!narrow[i](text, 8, "%X", &bad) && *e == ERANGE && !text[0]);
        CHECK(!narrow[i](text, sizeof(text), "%Y", &bad) && *e == EINVAL && !text[0]);
        memset(out, 0xa5, sizeof(out));
        CHECK(wide[i](odd, 5, L"%G", odd_tm) == 4 && !memcmp(odd, L"0007", 10));
        CHECK(out[0] == 0xa5 && out[11] == 0xa5);
        CHECK(!wide[i](odd, 5, L"%G", &bad) && *e == EINVAL && !out[1] && !out[2]);
        CHECK(invalids == 2 * (i + 1));
    }
    CHECK(cal[0] == 0xaa && cal[37] == 0xaa);
    time_names *names = snapshot();
    CHECK(names);
    CHECK(picture(text, sizeof(text), "%c", &epoch, names) == 17 && !strcmp(text, "01/01/70 00:00:00"));
    const wchar_t *old = names->w[42];
    names->w[42] = L"HHH:mmm:sss 'test' tt";
    CHECK(wpicture(odd, 256, L"%X", &bad, names));
    CHECK(!memcmp(odd, L"H01:m02:s03 test AM", sizeof(L"H01:m02:s03 test AM")));
    names->w[42] = old;
    release(names);
    unsigned char *base = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(base);
    unsigned char *edge = base + 0x1000;
    memcpy(base + 1, &early, sizeof(early));
    memcpy(base + 101, L"%Y", 6);
    time_names custom = {0};
    custom.w[42] = (const wchar_t *)(const void *)(base + 201);
    memcpy(base + 201, L"HH:mm:ss", sizeof(L"HH:mm:ss"));
    memcpy(base + 301, &custom, sizeof(custom));
    custom.w[42] = (const wchar_t *)(const void *)(edge - 1);
    memcpy(base + 1101, &custom, sizeof(custom));
    DWORD prior;
    CHECK(VirtualProtect(edge, 0x1000, PAGE_NOACCESS, &prior));
    CHECK(wide[1]((wchar_t *)(edge - 10), 5, (const wchar_t *)(base + 101), (const calendar *)(base + 1)) ==
          4);
    CHECK(!memcmp(edge - 10, L"0007", 10));
    CHECK(!wide[0]((wchar_t *)(edge - 9), 5, L"%Y", &early) && *e == EFAULT);
    CHECK(wpicture(odd, 256, L"%X", &bad, (time_names *)(void *)(base + 301)) == 8);
    CHECK(!memcmp(odd, L"01:02:03", 18));
    CHECK(!wpicture(odd, 256, L"%X", &bad, (time_names *)(void *)(edge - 10)) && *e == EFAULT);
    CHECK(!out[1] && !out[2]);
    CHECK(!picture(text, sizeof(text), "%X", &bad, (time_names *)(void *)(base + 1101)) && *e == EFAULT);
    CHECK(!text[0]);
    CHECK(VirtualFree(base, 0, MEM_RELEASE));
    CHECK(set(saved) == invalid && invalids == 4);
    return 0;
}
int main(void) {
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    CHECK(u && !run(u));
    CHECK(FreeLibrary(u));
    puts("PASS ucrt_strftime");
    return 0;
}
