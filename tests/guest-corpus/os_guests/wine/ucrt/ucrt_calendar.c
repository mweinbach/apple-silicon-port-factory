/* Calendar and timing regression compiled for the Win64 thunk ABI. */
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <limits.h>

typedef struct {
    int sec, min, hour, day, mon, year, wday, yday, dst;
} calendar;
_Static_assert(sizeof(calendar) == 36, "Win64 calendar ABI");
typedef double(__cdecl *diff32)(int, int);
typedef double(__cdecl *diff64)(long long, long long);
typedef int(__cdecl *mk32)(calendar *);
typedef long long(__cdecl *mk64)(calendar *);
typedef calendar *(__cdecl *unpack64)(const long long *);
typedef void(__cdecl *handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef handler(__cdecl *set_handler)(handler);
static volatile unsigned tls, process;
static void __cdecl local(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    tls++;
}
static void __cdecl global(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    process++;
}
static int run(HMODULE dll, int modern, int pre80, int os) {
#define GET(name) (void *)GetProcAddress(dll, os ? "_o_" name : name)
    mk32 utc32 = GET("_mkgmtime32"), wall32 = GET("_mktime32");
    mk64 utc64 = GET("_mkgmtime64"), wall64 = GET("_mktime64");
    unpack64 localtime64 = (void *)GetProcAddress(dll, "_localtime64");
    diff32 d32 = GET("_difftime32");
    diff64 d64 = GET("_difftime64");
#undef GET
    int *(__cdecl * status)(void) = (void *)GetProcAddress(dll, "_errno");
    CHECK(utc32 && utc64 && wall32 && wall64 && d32 && d64 && status && localtime64);
    int *e = status();
    *e = 71;
    CHECK(d32(0, 7) == -7.0 && d64(0, 7) == -7.0 && *e == 71);
    CHECK(d64(LLONG_MAX, LLONG_MAX - 7) == 7.0);
    CHECK(d64(5, -20) == (modern ? 0.0 : 25.0) && *e == (modern ? EINVAL : 71));
    *e = 72;
    CHECK(d32(-20, 5) == (modern ? 0.0 : -25.0) && *e == (modern ? EINVAL : 72));
    CHECK(!tls && !process);
    unsigned char bytes[38];
    memset(bytes, 0xb5, sizeof(bytes));
    calendar *odd = (calendar *)(void *)(bytes + 1);
    calendar input = {120, 58, 23, 31, -1, 71, INT_MAX, INT_MIN, 1};
    memcpy(odd, &input, sizeof(input));
    CHECK(utc64(odd) == 31536000LL);
    calendar normalized;
    memcpy(&normalized, odd, sizeof(normalized));
    CHECK(normalized.year == 71 && normalized.mon == 0 && normalized.day == 1);
    CHECK(normalized.hour == 0 && normalized.min == 0 && normalized.sec == 0);
    CHECK(normalized.wday == 5 && normalized.yday == 0 && !normalized.dst);
    calendar boundary = {7, 14, 3, 19, 0, 138, 0, 0, 0};
    CHECK(utc32(&boundary) == INT_MAX);
    boundary.sec = 8;
    *e = 76;
    CHECK(utc32(&boundary) == -1);
    if (modern)
        CHECK(*e == EINVAL);
    CHECK(utc64(&boundary) == 2147483648LL);
    const long long stamp = 1700000000LL;
    calendar *here = localtime64(&stamp);
    CHECK(here);
    memcpy(odd, here, sizeof(*here));
    CHECK(wall32(odd) == stamp && wall64(odd) == stamp);
    CHECK(bytes[0] == 0xb5 && bytes[37] == 0xb5);
    if (modern) {
        unsigned char *p = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(p);
        DWORD old;
        memcpy(p + 0x1000 - sizeof(input), &input, sizeof(input));
        CHECK(VirtualProtect(p + 0x1000, 0x1000, PAGE_NOACCESS, &old));
        CHECK(utc32((calendar *)(void *)(p + 0x1000 - sizeof(input))) == 31536000);
        CHECK(utc32((calendar *)(void *)(p + 0x1001 - sizeof(input))) == -1 && *e == EFAULT);
        CHECK(VirtualFree(p, 0, MEM_RELEASE));
    }
    *e = 73;
    CHECK(utc64(NULL) == -1 && *e == EINVAL);
    CHECK(wall32(NULL) == -1 && *e == EINVAL);
    CHECK(tls == (modern ? 2u : 0u));
    CHECK(process == ((!pre80 && !modern) ? 2u : 0u));
    tls = process = 0;
    return 0;
}
int main(void) {
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    CHECK(u);
    int(__cdecl * ticks)(void) = (void *)GetProcAddress(u, "clock");
    set_handler set_local = (void *)GetProcAddress(u, "_set_thread_local_invalid_parameter_handler");
    set_handler set_global = (void *)GetProcAddress(u, "_set_invalid_parameter_handler");
    CHECK(ticks && set_local && set_global);
    LARGE_INTEGER a, b, f;
    CHECK(QueryPerformanceFrequency(&f) && QueryPerformanceCounter(&a));
    Sleep(15);
    CHECK(QueryPerformanceCounter(&b));
    int elapsed = ticks();
    CHECK(elapsed >= 0 && elapsed + 1 >= (b.QuadPart - a.QuadPart) * 1000 / f.QuadPart);
    handler l = set_local(local), g = set_global(global);
    CHECK(!run(u, 1, 0, 0) && !run(u, 1, 0, 1));
    const wchar_t *dlls[] = {L"msvcrt.dll",   L"msvcr80.dll",  L"msvcr90.dll",
                             L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    for (unsigned i = 0; i < sizeof(dlls) / sizeof(*dlls); ++i) {
        HMODULE dll = LoadLibraryW(dlls[i]);
        CHECK(dll);
        CHECK(!run(dll, 0, i == 0, 0));
        CHECK(FreeLibrary(dll));
    }
    CHECK(set_global(g) == global && set_local(l) == local);
    CHECK(ticks() >= elapsed);
    CHECK(FreeLibrary(u));
    puts("PASS ucrt_calendar");
    return 0;
}
