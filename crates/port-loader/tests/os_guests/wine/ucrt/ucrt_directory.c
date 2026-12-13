#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <stddef.h>
#include <io.h>
#ifdef __MINGW32__
#define _finddata64_t __finddata64_t
#endif

#define GET(h, name) (void *)GetProcAddress((h), (name))
typedef intptr_t(__cdecl *first_fn)(const void *, void *);
typedef int(__cdecl *next_fn)(intptr_t, void *);
typedef int(__cdecl *close_fn)(intptr_t);
typedef void(__cdecl *handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static volatile unsigned local_calls, global_calls;
#define CALLBACK_(id)                                                                                       \
    static void __cdecl id(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) { \
        (void)a;                                                                                            \
        (void)b;                                                                                            \
        (void)c;                                                                                            \
        (void)d;                                                                                            \
        (void)e;                                                                                            \
        ++id##_calls;                                                                                       \
    }
CALLBACK_(local)
CALLBACK_(global)
#define ROW(p, s)                                                                      \
    {p "_findfirst" #s, p "_findnext" #s, offsetof(struct _finddata##s##_t, name), 0}, \
        {p "_wfindfirst" #s, p "_wfindnext" #s, offsetof(struct _wfinddata##s##_t, name), 1}
static const struct row {
    const char *first, *next;
    unsigned offset, wide;
} rows[] = {ROW("", 32),    ROW("", 32i64),    ROW("", 64i32),    ROW("", 64),
            ROW("_o_", 32), ROW("_o_", 32i64), ROW("_o_", 64i32), ROW("_o_", 64)};

static int check_find(HMODULE h, const wchar_t *wide, unsigned count) {
    char name[4 * MAX_PATH];
    CHECK(WideCharToMultiByte(CP_UTF8, 0, wide, -1, name, sizeof(name), NULL, NULL) > 0);
    const char *base = strrchr(name, '\\');
    const wchar_t *widebase = wcsrchr(wide, L'\\');
    CHECK(base && widebase);
    ++base;
    ++widebase;
    int *(__cdecl * status)(void) = GET(h, "_errno");
    close_fn close = GET(h, "_findclose");
    CHECK(status && close);
    int *e = status();
    for (unsigned i = 0; i < count; ++i) {
        const struct row *r = &rows[i];
        first_fn first = GET(h, r->first);
        next_fn next = GET(h, r->next);
        CHECK(first && next);
        unsigned char buf[562];
        memset(buf, 0x5a, sizeof(buf));
        intptr_t handle = first(r->wide ? (const void *)wide : (const void *)name, buf + 1);
        CHECK(handle != -1 && handle);
        unsigned char scratch[562];
        int exhausted = next(handle, scratch + 1), error = *e;
        CHECK(!close(handle));
        CHECK(exhausted == -1 && error == ENOENT);
        CHECK(buf[0] == 0x5a && buf[561] == 0x5a);
        if (r->offset > 24)
            CHECK(buf[5] == 0x5a && buf[8] == 0x5a);
        const void *expected = r->wide ? (const void *)widebase : (const void *)base;
        size_t length = r->wide ? 2 * (wcslen(widebase) + 1) : strlen(base) + 1;
        CHECK(!memcmp(buf + 1 + r->offset, expected, length));
        CHECK(buf[1 + r->offset + length] == 0x5a);
    }
    return 0;
}

static int check_validation(HMODULE u, HMODULE vc, HMODULE pre) {
    handler(__cdecl * thread_handler)(handler) = GET(u, "_set_thread_local_invalid_parameter_handler");
    handler(__cdecl * global_handler)(handler) = GET(vc, "_set_invalid_parameter_handler");
    int *(__cdecl * status)(void) = GET(u, "_errno");
    char *(__cdecl * cwd)(char *, int) = GET(u, "_o__getcwd");
    wchar_t *(__cdecl * dcwd)(int, wchar_t *, int) = GET(u, "_wgetdcwd");
    unsigned(__cdecl * disk)(unsigned, void *) = GET(u, "_o__getdiskfree");
    unsigned(__cdecl * vc_disk)(unsigned, void *) = GET(vc, "_getdiskfree");
    unsigned(__cdecl * pre_disk)(unsigned, void *) = GET(pre, "_getdiskfree");
    int(__cdecl * chmod_a)(const char *, int) = GET(u, "_chmod");
    int(__cdecl * chmod_w)(const wchar_t *, int) = GET(u, "_o__wchmod");
    first_fn first = GET(u, "_o__findfirst32i64");
    next_fn next = GET(u, "_o__wfindnext32i64");
    close_fn close = GET(u, "_o__findclose");
    wchar_t *(__cdecl * full)(wchar_t *, const wchar_t *, size_t) = GET(u, "_o__wfullpath");
    CHECK(thread_handler && global_handler && status && cwd && dcwd && disk && vc_disk && pre_disk);
    CHECK(chmod_a && chmod_w && first && next && close && full);
    int *e = status();
    unsigned char bytes[600];
    memset(bytes, 0xa5, sizeof(bytes));
    void *odd = bytes + 1;
    handler prior_global = global_handler(global);
    handler prior_thread = thread_handler(local);
    CHECK(!cwd(odd, 0) && *e == EINVAL);
    CHECK(!dcwd(27, odd, 260) && *e == EACCES);
    CHECK(disk(27, odd) == EINVAL && *e == EINVAL);
    CHECK(disk(0, NULL) == EINVAL && *e == EINVAL);
    CHECK(chmod_a(NULL, 0400) == -1 && *e == EINVAL);
    CHECK(chmod_w(NULL, 0600) == -1 && *e == EINVAL);
    CHECK(first(NULL, odd) == -1 && *e == EINVAL);
    CHECK(next(0, odd) == -1 && *e == EINVAL);
    CHECK(next(-1, odd) == -1 && *e == EINVAL);
    CHECK(next(12, NULL) == -1 && *e == EINVAL);
    CHECK(close(-1) == -1 && *e == ENOENT);
    CHECK(vc_disk(27, odd) == EINVAL && pre_disk(27, odd) == ERROR_INVALID_PARAMETER);
    const wchar_t *profiles[] = {L"msvcr80.dll", L"msvcr90.dll", L"msvcr100.dll"};
    for (unsigned i = 0; i < sizeof(profiles) / sizeof(*profiles); ++i) {
        HMODULE dll = LoadLibraryW(profiles[i]);
        CHECK(dll);
        char *(__cdecl * a)(int, char *, int) = GET(dll, "_getdcwd_nolock");
        wchar_t *(__cdecl * w)(int, wchar_t *, int) = GET(dll, "_wgetdcwd_nolock");
        int *(__cdecl * crt_error)(void) = GET(dll, "_errno");
        CHECK(a && w && crt_error);
        *crt_error() = 72;
        CHECK(!a(27, odd, 7) && *crt_error() == EACCES);
        *crt_error() = 72;
        CHECK(!w(27, odd, 7) && *crt_error() == EACCES);
        CHECK(local_calls == 10 && global_calls == 3 + 2 * i);
        CHECK(FreeLibrary(dll));
    }
    CHECK(thread_handler(prior_thread) == local && global_handler(prior_global) == global);
    CHECK(local_calls == 10 && global_calls == 7);
    for (unsigned i = 0; i < sizeof(bytes); ++i)
        CHECK(bytes[i] == 0xa5);
    CHECK(full(odd, L"C:\\temp\\..\\next/", 9) == odd);
    CHECK(!memcmp(odd, L"C:\\next\\", 18) && bytes[19] == 0xa5);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"ucrtbase.dll"), vc = LoadLibraryW(L"msvcr120.dll"),
            pre = LoadLibraryW(L"msvcrt.dll");
    CHECK(u && vc && pre);
    wchar_t dir[MAX_PATH], file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"d12", 0, file));
    int rc = check_find(u, file, 16) || check_find(vc, file, 8);
    CHECK(DeleteFileW(file));
    CHECK(!rc && !check_validation(u, vc, pre));
    CHECK(FreeLibrary(pre) && FreeLibrary(vc) && FreeLibrary(u));
    puts("PASS ucrt_directory");
    return 0;
}
