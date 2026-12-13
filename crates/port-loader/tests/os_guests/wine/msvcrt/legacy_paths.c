// Exercise legacy MAX_PATH routines, 9-argument splitting and input flushing.
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *Install)(Invalid);
static volatile int global_calls, local_calls, bad_args;
static const wchar_t var[] = L"CRT_LEGACY_PATH_TEST_D49D";

static void __cdecl global_handler(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                                   uintptr_t e) {
    if (a || b || c || d || e)
        ++bad_args;
    ++global_calls;
}
static void __cdecl local_handler(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                                  uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++local_calls;
}
#define BIND(type, sym, ...)                                               \
    type(__cdecl *p_##sym)(__VA_ARGS__) = (void *)GetProcAddress(h, #sym); \
    CHECK(p_##sym)

static int check_stream(HMODULE h, int versioned) {
    BIND(FILE *, tmpfile, void);
    BIND(int, fclose, FILE *);
    BIND(int, fflush, FILE *);
    BIND(int, fseek, FILE *, long, int);
    BIND(int, fputs, const char *, FILE *);
    BIND(int, fgetc, FILE *);
    BIND(int, _fileno, FILE *);
    BIND(long, _lseek, int, long, int);
    BIND(int, _commit, int);
    BIND(int *, _errno, void);
    int before = global_calls;
    CHECK(p__commit(-2) == -1 && *p__errno() == EBADF);
    CHECK(global_calls == before + 1 && !local_calls);
    FILE *f = p_tmpfile();
    CHECK(f);
    int fd = p__fileno(f);
    CHECK(fd >= 0 && !p_fputs("abcd", f) && !p_fflush(f) && !p__commit(fd));
    CHECK(!p_fseek(f, 0, 0) && p_fgetc(f) == 'a');
    CHECK(!p__lseek(fd, 0, 0) && !p_fflush(NULL) && p_fgetc(f) == 'b');
    CHECK(!p__lseek(fd, 0, 0) && !p_fflush(f) && p_fgetc(f) == 'a');
    if (versioned) {
        BIND(int, _fflush_nolock, FILE *);
        CHECK(!p__lseek(fd, 0, 0) && !p__fflush_nolock(f) && p_fgetc(f) == 'a');
    }
    CHECK(!p_fclose(f));
    CHECK(global_calls == before + 1 && !local_calls && !bad_args);
    return 0;
}

static int check_paths(HMODULE h, const wchar_t *file, const wchar_t *name, int crtdll, int versioned) {
    BIND(int *, _errno, void);
    BIND(int, _access, const char *, int);
    BIND(void, _makepath, char *, const char *, const char *, const char *, const char *);
    BIND(void, _searchenv, const char *, const char *, char *);
    int before = global_calls;
    char narrow[MAX_PATH];
    p__makepath(narrow, "Q:", "\\d", "key", "txt");
    CHECK(!strcmp(narrow, "Q:\\d\\key.txt"));
    CHECK(p__access(NULL, 0) == -1 && *p__errno() == EINVAL);
    p__searchenv(NULL, NULL, narrow);
    CHECK(!strcmp(narrow, "Q:\\d\\key.txt") && *p__errno() == EINVAL);
    CHECK(global_calls == before + 2 && !local_calls && !bad_args);
    if (crtdll)
        return 0;

    BIND(int, _waccess_s, const wchar_t *, int);
    BIND(int, _waccess, const wchar_t *, int);
    BIND(int, _access_s, const char *, int);
    BIND(int, _wmakepath_s, wchar_t *, size_t, const wchar_t *, const wchar_t *, const wchar_t *,
         const wchar_t *);
    BIND(int, _wsearchenv_s, const wchar_t *, const wchar_t *, wchar_t *, size_t);
    BIND(int, _wsplitpath_s, const wchar_t *, wchar_t *, size_t, wchar_t *, size_t, wchar_t *, size_t,
         wchar_t *, size_t);
    CHECK(p__access_s("not-used", 1) == EINVAL && p__waccess(file, 8) == -1);
    CHECK(p__waccess_s(file, 4) == 0);
    CHECK(global_calls == before + 4);
    unsigned char path_mem[2 * MAX_PATH + 2];
    memset(path_mem, 0x5a, sizeof(path_mem));
    wchar_t *path = (wchar_t *)(path_mem + 1);
    CHECK(p__wsearchenv_s(NULL, var, path, MAX_PATH) == EINVAL);
    CHECK(path_mem[1] == 0x5a && path_mem[2] == 0x5a);
    CHECK(!p__wsearchenv_s(name, var, path, MAX_PATH));
    CHECK(!memcmp(path_mem + 1, file, (wcslen(file) + 1) * sizeof(wchar_t)));
    CHECK(p__wsearchenv_s(name, var, path, 1) == ERANGE);
    CHECK(!path_mem[1] && !path_mem[2] && global_calls == before + 6);
    const wchar_t unit[] = {0xd800, 0};
    CHECK(!p__wmakepath_s(path, 9, L"C", L"\\d", unit, L"x"));
    const wchar_t expected[] = {'C', ':', '\\', 'd', '\\', 0xd800, '.', 'x', 0};
    CHECK(!memcmp(path_mem + 1, expected, sizeof(expected)));
    CHECK(path_mem[0] == 0x5a && path_mem[sizeof(path_mem) - 1] == 0x5a);
    wchar_t drive[3], dir[4], stem[2];
    unsigned char ext[8];
    memset(ext, 0x5a, sizeof(ext));
    wchar_t *suffix = (wchar_t *)(ext + 1);
    CHECK(!p__wsplitpath_s(path, drive, 3, dir, 4, stem, 2, suffix, 3));
    CHECK(!wcscmp(drive, L"C:") && !wcscmp(dir, L"\\d\\"));
    CHECK(stem[0] == 0xd800 && !stem[1] && !memcmp(ext + 1, L".x", 6));
    CHECK(p__wsplitpath_s(path, drive, 3, dir, 4, stem, 2, suffix, 2) == ERANGE);
    CHECK(!drive[0] && !dir[0] && !stem[0] && !ext[1] && !ext[2]);
    CHECK(p__wsplitpath_s(path, drive, 3, dir, 4, stem, 2, suffix, 0) == EINVAL);
    CHECK(ext[0] == 0x5a && ext[7] == 0x5a);
    CHECK(global_calls == before + 6 + versioned && !local_calls && !bad_args);
    return 0;
}

int main(void) {
    const char *dlls[] = {"crtdll.dll",   "msvcrt.dll",   "msvcr80.dll", "msvcr90.dll",
                          "msvcr100.dll", "msvcr110.dll", "msvcr120.dll"};
    HMODULE h = LoadLibraryW(L"ucrtbase.dll");
    CHECK(h);
    BIND(int, _wputenv_s, const wchar_t *, const wchar_t *);
    Install set_global = (void *)GetProcAddress(h, "_set_invalid_parameter_handler");
    Install set_local = (void *)GetProcAddress(h, "_set_thread_local_invalid_parameter_handler");
    CHECK(set_global && set_local);
    wchar_t dir[MAX_PATH], file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"cpt", 0, file));
    const wchar_t *name = wcsrchr(file, L'\\');
    CHECK(name && name[1]);
    CHECK(!p__wputenv_s(var, dir));
    // A Win32-only mutation must leave the CRT value visible to _wsearchenv_s.
    CHECK(SetEnvironmentVariableW(var, L"Z:\\missing"));
    Invalid old = set_global(global_handler), saved_thread = set_local(local_handler);
    int failed = 0;
    for (int i = 0; i < 7; ++i) {
        HMODULE crt = LoadLibraryA(dlls[i]);
        if (!crt || check_paths(crt, file, name + 1, i == 0, i >= 2) || check_stream(crt, i >= 2)) {
            fprintf(stderr, "legacy paths provider %s\n", dlls[i]);
            failed = 1;
        }
        if (crt)
            CHECK(FreeLibrary(crt));
        if (failed)
            break;
    }
    CHECK(set_global(old) == global_handler && set_local(saved_thread) == local_handler);
    CHECK(!p__wputenv_s(var, L"") && DeleteFileW(file));
    CHECK(!failed && !local_calls && !bad_args && global_calls == 50);
    CHECK(FreeLibrary(h));
    puts("PASS legacy_paths");
    return 0;
}
