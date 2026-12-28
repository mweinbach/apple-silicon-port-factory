#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

static volatile int invalids;
typedef void(__cdecl *handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static void __cdecl invalid(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++invalids;
}

static int verify(HMODULE h, const wchar_t *dir, const wchar_t *file) {
#define GET(sym) (void *)GetProcAddress(h, sym)
    int(__cdecl * access_a)(const char *, int) = GET("_access");
    int(__cdecl * access_w)(const wchar_t *, int) = GET("_o__waccess_s");
    int(__cdecl * setvar)(const wchar_t *, const wchar_t *) = GET("_wputenv_s");
    int(__cdecl * search)(const wchar_t *, const wchar_t *, wchar_t *, size_t) = GET("_o__wsearchenv_s");
    int(__cdecl * split)(const wchar_t *, wchar_t *, size_t, wchar_t *, size_t, wchar_t *, size_t, wchar_t *,
                         size_t) = GET("_wsplitpath_s");
    int(__cdecl * combine)(wchar_t *, size_t, const wchar_t *, const wchar_t *, const wchar_t *,
                           const wchar_t *) = GET("_o__wmakepath_s");
    intptr_t(__cdecl * first)(const wchar_t *, void *) = GET("_wfindfirst32i64");
    int(__cdecl * next)(intptr_t, void *) = GET("_o__wfindnext32i64");
    int(__cdecl * close_search)(intptr_t) = GET("_findclose");
    int *(__cdecl * geterror)(void) = GET("_errno");
    unsigned long *(__cdecl * getdos)(void) = GET("__doserrno");
    handler(__cdecl * sethandler)(handler) = GET("_set_thread_local_invalid_parameter_handler");
    CHECK(access_a && access_w && setvar && search && split && combine);
    CHECK(first && next && close_search && geterror && getdos && sethandler);
    handler saved = sethandler(invalid);
    CHECK(access_a(NULL, 0) == -1 && *geterror() == EINVAL);
    CHECK(access_w(L"never-open-this", 1) == EINVAL && *geterror() == EINVAL);
    CHECK(access_w(dir, 6) == 0 && access_w(file, 6) == 0);
    CHECK(SetFileAttributesW(file, FILE_ATTRIBUTE_READONLY));
    CHECK(access_w(file, 2) == EACCES && *geterror() == EACCES && *getdos() == ERROR_ACCESS_DENIED);
    CHECK(!access_w(file, 4) && !access_w(file, 0));
    CHECK(SetFileAttributesW(file, FILE_ATTRIBUTE_NORMAL));
    CHECK(invalids == 2);
    const wchar_t *base = wcsrchr(file, L'\\');
    CHECK(base && *++base);
    unsigned char output[2 * MAX_PATH + 2];
    memset(output, 0xa3, sizeof output);
    wchar_t *odd = (wchar_t *)(output + 1);
    const wchar_t *key = L"__CRT_SEARCH_V12_PROBE";
    CHECK(!setvar(key, dir));
    CHECK(SetEnvironmentVariableW(key, L"Z:\\absent"));
    CHECK(!search(base, key, odd, MAX_PATH));
    wchar_t actual[MAX_PATH];
    memcpy(actual, odd, sizeof actual);
    CHECK(!wcscmp(file, actual));
    CHECK(search(NULL, key, odd, MAX_PATH) == EINVAL);
    CHECK(search(base, key, odd, 1) == ERANGE && !output[1] && !output[2]);
    CHECK(invalids == 4);
    CHECK(!setvar(key, L""));
    wchar_t drive[3], part[MAX_PATH], name[MAX_PATH], ext[MAX_PATH];
    CHECK(split(file, NULL, 1, NULL, 0, NULL, 0, NULL, 0) == EINVAL && invalids == 5);
    CHECK(split(file, drive, 3, part, MAX_PATH, name, 1, ext, MAX_PATH) == ERANGE);
    CHECK(!drive[0] && !part[0] && !name[0] && !ext[0] && invalids == 5);
    CHECK(!split(file, drive, 3, part, MAX_PATH, name, MAX_PATH, ext, MAX_PATH));
    CHECK(!combine(odd, MAX_PATH, drive, part, name, ext));
    memcpy(actual, odd, sizeof actual);
    CHECK(!wcscmp(file, actual) && output[0] == 0xa3 && output[sizeof output - 1] == 0xa3);
    CHECK(combine(odd, 1, drive, part, name, ext) == ERANGE && invalids == 6);
    CHECK(!output[1] && !output[2] && sethandler(saved) == invalid);

    unsigned char info[546];
    memset(info, 0x42, sizeof info);
    intptr_t find = first(file, info + 1);
    CHECK(find != -1);
    uint64_t size;
    memcpy(&size, info + 17, 8);
    memcpy(actual, info + 25, sizeof actual);
    CHECK(size == 0 && !wcscmp(actual, base) && info[0] == 0x42 && info[545] == 0x42);
    CHECK(next(find, info + 1) == -1 && *geterror() == ENOENT);
    CHECK(!close_search(find));
    return 0;
}

int main(void) {
    HMODULE h = LoadLibraryW(L"ucrtbase.dll");
    wchar_t dir[MAX_PATH], file[MAX_PATH];
    CHECK(h && GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"p12", 0, file));
    int rc = verify(h, dir, file);
    SetFileAttributesW(file, FILE_ATTRIBUTE_NORMAL);
    CHECK(DeleteFileW(file));
    CHECK(FreeLibrary(h));
    CHECK(!rc);
    puts("PASS ucrt_paths");
    return 0;
}
