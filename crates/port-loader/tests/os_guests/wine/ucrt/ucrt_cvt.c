#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

typedef char *(__cdecl *digit_fn)(double, int, int *, int *);
typedef int(__cdecl *digit_s_fn)(char *, size_t, double, int, int *, int *);
typedef void(__cdecl *invalid_fn)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef invalid_fn(__cdecl *set_handler_fn)(invalid_fn);
static volatile unsigned invalid_calls;
static void __cdecl invalid(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                            uintptr_t reserved) {
    (void)expr;
    (void)func;
    (void)file;
    (void)line;
    (void)reserved;
    ++invalid_calls;
}

int main(void) {
    HMODULE mod = LoadLibraryW(L"ucrtbase.dll");
    CHECK(mod);
    digit_fn ec = (void *)GetProcAddress(mod, "_ecvt");
    digit_fn fc = (void *)GetProcAddress(mod, "_fcvt");
    digit_s_fn ecs = (void *)GetProcAddress(mod, "_ecvt_s");
    digit_s_fn fcs = (void *)GetProcAddress(mod, "_fcvt_s");
    char *(__cdecl * gc)(double, int, char *) = (void *)GetProcAddress(mod, "_gcvt");
    int(__cdecl * gcs)(char *, size_t, double, int) = (void *)GetProcAddress(mod, "_gcvt_s");
    int(__cdecl * ld)(void *, const char *) = (void *)GetProcAddress(mod, "_atoldbl");
    int(__cdecl * ldl)(void *, const char *, void *) = (void *)GetProcAddress(mod, "_atoldbl_l");
    int *(__cdecl * err)(void) = (void *)GetProcAddress(mod, "_errno");
    set_handler_fn set_handler = (void *)GetProcAddress(mod, "_set_thread_local_invalid_parameter_handler");
    CHECK(ec && fc && ecs && fcs && gc && gcs && ld && ldl && err && set_handler);
    int point = 0, sign = 0;
    char *tls = ec(-0.125, 2, &point, &sign);
    CHECK(tls && !strcmp(tls, "13") && point == 0 && sign == 1);
    CHECK(fc(99.99, 1, &point, &sign) == tls && !strcmp(tls, "1000") && point == 3 && sign == 0);
    char buf[64];
    unsigned char offsets[11];
    memset(offsets, 0xcc, sizeof(offsets));
    CHECK(!fcs(buf, sizeof(buf), -123.25, 2, (int *)(offsets + 1), (int *)(offsets + 6)));
    memcpy(&point, offsets + 1, sizeof(point));
    memcpy(&sign, offsets + 6, sizeof(sign));
    CHECK(!strcmp(buf, "12325") && point == 3 && sign == 1);
    CHECK(offsets[0] == 0xcc && offsets[5] == 0xcc && offsets[10] == 0xcc);
    CHECK(!ecs(buf, sizeof(buf), -0.0, 3, &point, &sign) && !strcmp(buf, "000") && point == 0 && sign == 1);
    CHECK(gc(1.2, 5, buf) == buf && !strcmp(buf, "1.2"));
    CHECK(!gcs(buf, sizeof(buf), -123456.0, 3) && !strcmp(buf, "-1.23e+005"));

    unsigned char packed[12];
    const unsigned char extended_one[] = {1, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x3f};
    memset(packed, 0xdd, sizeof(packed));
    *err() = 123;
    CHECK(!ld(packed + 1, "1.0000000000000000001") && !memcmp(packed + 1, extended_one, 10));
    CHECK(ldl(packed + 1, "-1e-99999", NULL) == 4 && packed[10] == 0x80);
    CHECK(ld(packed + 1, "1e99999") == 3 && packed[8] == 0x80 && packed[9] == 0xff && packed[10] == 0x7f);
    CHECK(*err() == 123 && packed[0] == 0xdd && packed[11] == 0xdd);

    invalid_fn old = set_handler(invalid);
    memset(buf, 'x', sizeof(buf));
    int rc = ecs(buf, 4, 1.0, 3, &point, &sign);
    int code = *err();
    set_handler(old);
    CHECK(rc == ERANGE && code == ERANGE && invalid_calls == 1 && buf[0] == 0 && buf[4] == 'x');
    CHECK(FreeLibrary(mod));
    puts("PASS ucrt_cvt");
    return 0;
}
