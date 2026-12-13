#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

static volatile unsigned invalids;
typedef void(__cdecl *handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static void __cdecl invalid(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++invalids;
}

static int verify(HMODULE h, const wchar_t *source, const wchar_t *target) {
#define GET(name) (void *)GetProcAddress(h, name)
    int(__cdecl * remove_w)(const wchar_t *) = GET("_o__wremove");
    int(__cdecl * erase_w)(const wchar_t *) = GET("_wunlink");
    int(__cdecl * rename_w)(const wchar_t *, const wchar_t *) = GET("_o__wrename");
    int(__cdecl * open_w)(const wchar_t *, int, int, ...) = GET("_wsopen");
    int(__cdecl * close_fd)(int) = GET("_o__close");
    int(__cdecl * chmod_w)(const wchar_t *, int) = GET("_wchmod");
    int(__cdecl * mkdir_w)(const wchar_t *) = GET("_o__wmkdir");
    int(__cdecl * rmdir_w)(const wchar_t *) = GET("_wrmdir");
    int(__cdecl * chdir_w)(const wchar_t *) = GET("_wchdir");
    int(__cdecl * chdir_a)(const char *) = GET("_o__chdir");
    int *(__cdecl * get_errno)(void) = GET("_errno");
    unsigned long *(__cdecl * get_doserrno)(void) = GET("__doserrno");
    handler(__cdecl * set)(handler) = GET("_set_thread_local_invalid_parameter_handler");
    CHECK(remove_w && erase_w && rename_w && open_w && close_fd && chmod_w);
    CHECK(mkdir_w && rmdir_w && chdir_w && chdir_a && get_errno && get_doserrno && set);
    int *e = get_errno();
    unsigned long *dos = get_doserrno();
    CHECK(e && dos);
    handler saved = set(invalid);
    CHECK(chdir_w(NULL) == -1 && *e == EINVAL && *dos == 0);
    CHECK(chdir_a(NULL) == -1 && *e == EINVAL && *dos == 0);
    CHECK(set(saved) == invalid && invalids == 2);

    CHECK(rename_w(source, target) == -1 && *e == EACCES);
    CHECK(*dos == ERROR_ALREADY_EXISTS || *dos == ERROR_FILE_EXISTS);
    CHECK(GetFileAttributesW(source) != INVALID_FILE_ATTRIBUTES);
    CHECK(GetFileAttributesW(target) != INVALID_FILE_ATTRIBUTES);
    CHECK(!remove_w(target));
    int fd = open_w(source, 0x8000, 0x40, 0);
    CHECK(fd >= 0);
    int first = erase_w(source), first_errno = *e;
    DWORD first_dos = *dos;
    int second = rename_w(source, target), second_errno = *e;
    DWORD second_dos = *dos;
    CHECK(!close_fd(fd));
    CHECK(first == -1 && first_errno == EACCES && first_dos == ERROR_SHARING_VIOLATION);
    CHECK(second == -1 && second_errno == EACCES && second_dos == ERROR_SHARING_VIOLATION);
    CHECK(!rename_w(source, target));
    CHECK(!chmod_w(target, 0400));
    CHECK(remove_w(target) == -1 && *e == EACCES && *dos == ERROR_ACCESS_DENIED);
    CHECK(!chmod_w(target, 0600));
    CHECK(!erase_w(target));
    CHECK(remove_w(target) == -1 && *e == ENOENT);

    CHECK(!mkdir_w(source));
    CHECK(mkdir_w(source) == -1 && *e == EEXIST);
    CHECK(!chdir_w(source));
    CHECK(rmdir_w(source) == -1 && *e == ENOTEMPTY);
    CHECK(rmdir_w(L"") == -1 && *e == ENOENT);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE h = LoadLibraryW(L"ucrtbase.dll");
    CHECK(h);
    static wchar_t cwd[32768], dir[MAX_PATH], source[MAX_PATH], target[MAX_PATH];
    DWORD n = GetCurrentDirectoryW(32768, cwd);
    CHECK(n && n < 32768);
    CHECK(GetTempPathW(MAX_PATH, dir));
    CHECK(GetTempFileNameW(dir, L"u12", 0, source));
    CHECK(GetTempFileNameW(dir, L"v12", 0, target));
    int rc = verify(h, source, target);
    CHECK(SetCurrentDirectoryW(cwd));
    if (rc == 0) {
        int(__cdecl * rmdir_w)(const wchar_t *) = GET("_o__wrmdir");
        CHECK(rmdir_w && !rmdir_w(source));
        CHECK(rmdir_w(source) == -1);
    } else {
        SetFileAttributesW(source, FILE_ATTRIBUTE_NORMAL);
        SetFileAttributesW(target, FILE_ATTRIBUTE_NORMAL);
        DeleteFileW(source);
        DeleteFileW(target);
        RemoveDirectoryW(source);
    }
    CHECK(FreeLibrary(h));
    CHECK(rc == 0);
    puts("PASS ucrt_fileops");
    return 0;
}
