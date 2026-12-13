// Win64 slots include floating arguments passed through a va_list.
#undef _WIN32_WINNT
#include "check.h"
#include <stdarg.h>

typedef int (__cdecl *format_fn)(uint64_t, char *, size_t, const char *, void *, va_list);
typedef int (__cdecl *utc_fn)(void *, int);
typedef short (__cdecl *norm_fn)(unsigned short *);
typedef void (__cdecl *trigger_fn)(HMODULE);

static int invoke(format_fn fn, uint64_t options, char *out, size_t capacity, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = fn(options, out, capacity, fmt, NULL, ap);
    va_end(ap);
    return n;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    HMODULE v = LoadLibraryW(L"vcruntime140.dll");
    CHECK(u && v);
    format_fn fmt = (format_fn)(void *)GetProcAddress(u, "__stdio_common_vsprintf_p");
    format_fn os_fmt = (format_fn)(void *)GetProcAddress(u, "_o___stdio_common_vsprintf_p");
    utc_fn now = (utc_fn)(void *)GetProcAddress(u, "_timespec64_get");
    utc_fn os_now = (utc_fn)(void *)GetProcAddress(u, "_o__timespec64_get");
    norm_fn norm = (norm_fn)(void *)GetProcAddress(u, "_dnorm");
    norm_fn os_norm = (norm_fn)(void *)GetProcAddress(u, "_o__dnorm");
    norm_fn fnorm = (norm_fn)(void *)GetProcAddress(u, "_fdnorm");
    CHECK(fmt && os_fmt && now && os_now && norm && os_norm && fnorm);
    CHECK(!GetProcAddress(u, "_o__fdnorm"));
    CHECK(!GetProcAddress(u, "_o__o__dnorm"));

    char bytes[32];
    memset(bytes, 0x37, sizeof bytes);
    const char *format = "%3$s:%2$.*1$f";
    CHECK(invoke(fmt, 0, NULL, 0, format, 2, 3.25, "rpm") == 8);
    CHECK(invoke(fmt, 0, bytes + 1, 9, format, 2, 3.25, "rpm") == 8);
    CHECK(!memcmp(bytes + 1, "rpm:3.25", 9));
    CHECK(bytes[0] == 0x37 && bytes[10] == 0x37);
    CHECK(invoke(os_fmt, 2, bytes + 1, 4, "%2$*1$s", 6, "xyz") == 6);
    CHECK(!memcmp(bytes + 1, "   ", 4));
    CHECK(invoke(fmt, 1, bytes + 1, 4, "%2$*1$s", 6, "xyz") == -1);
    CHECK(!memcmp(bytes + 1, "   x", 4));

    memset(bytes, 0x37, sizeof bytes);
    CHECK(now(bytes + 1, 2) == 0);
    for (size_t i = 0; i < sizeof bytes; ++i) CHECK(bytes[i] == 0x37);
    CHECK(now(bytes + 1, 1) == 1 && os_now(bytes + 1, 1) == 1);
    int64_t seconds;
    int32_t nanos;
    memcpy(&seconds, bytes + 1, 8);
    memcpy(&nanos, bytes + 9, 4);
    CHECK(seconds > 0 && nanos >= 0 && nanos < 1000000000 && nanos % 100 == 0);
    CHECK(bytes[0] == 0x37 && bytes[13] == 0x37 && bytes[16] == 0x37);

    uint64_t d = UINT64_C(0x8000000000000003);
    memcpy(bytes + 1, &d, 8);
    CHECK(norm((unsigned short *)(void *)(bytes + 1)) == -50);
    memcpy(&d, bytes + 1, 8);
    CHECK(d == UINT64_C(0x8008000000000000));
    CHECK(os_norm((unsigned short *)(void *)(bytes + 1)) == 0);
    uint32_t f = 1;
    memcpy(bytes + 1, &f, 4);
    CHECK(fnorm((unsigned short *)(void *)(bytes + 1)) == -22);
    memcpy(&f, bytes + 1, 4);
    CHECK(f == 0 && bytes[0] == 0x37);

    trigger_fn enter = (trigger_fn)(void *)GetProcAddress(v, "__telemetry_main_invoke_trigger");
    trigger_fn leave = (trigger_fn)(void *)GetProcAddress(v, "__telemetry_main_return_trigger");
    CHECK(enter && leave);
    SetLastError(0x01020304);
    enter(v);
    leave(v);
    CHECK(GetLastError() == 0x01020304);
    puts("PASS crt_ucrt_positional");
    return 0;
}
