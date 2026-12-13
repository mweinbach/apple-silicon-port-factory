#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <errno.h>

typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static volatile int invalid_calls;
static volatile int process_calls;
static void __cdecl invalid(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    invalid_calls += (a || b || c || d || e) ? 100 : 1;
}
static void __cdecl process_error(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                                  uintptr_t e) {
    process_calls += (a || b || c || d || e) ? 100 : 1;
}

static char *append(char *out, DWORD number, DWORD radix) {
    if (number >= radix)
        out = append(out, number / radix, radix);
    *out++ = "0123456789abcdefghijklmnopqrstuvwxyz"[number % radix];
    *out = 0;
    return out;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    HMODULE legacy = LoadLibraryW(L"msvcrt.dll");
    HMODULE m120 = LoadLibraryW(L"msvcr120.dll");
    CHECK(crt && legacy && m120);
#define LOAD(ret, fn, sig)                                       \
    ret(__cdecl *p_##fn) sig = (void *)GetProcAddress(crt, #fn); \
    CHECK(p_##fn)
    LOAD(char *, _mktemp, (char *));
    LOAD(int, _mktemp_s, (char *, size_t));
    LOAD(wchar_t *, _wmktemp, (wchar_t *));
    LOAD(int, _wmktemp_s, (wchar_t *, size_t));
    LOAD(char *, tmpnam, (char *));
    LOAD(int, tmpnam_s, (char *, size_t));
    LOAD(wchar_t *, _wtmpnam, (wchar_t *));
    LOAD(int, _wtmpnam_s, (wchar_t *, size_t));
    LOAD(char *, _tempnam, (const char *, const char *));
    LOAD(wchar_t *, _wtempnam, (const wchar_t *, const wchar_t *));
    LOAD(int, _rmtmp, (void));
    LOAD(int *, _errno, (void));
    LOAD(Invalid, _set_invalid_parameter_handler, (Invalid));
    LOAD(Invalid, _set_thread_local_invalid_parameter_handler, (Invalid));
    LOAD(void, free, (void *));
    LOAD(FILE *, fopen, (const char *, const char *));
    LOAD(int, fclose, (FILE *));
    LOAD(FILE *, tmpfile, (void));
    LOAD(int, tmpfile_s, (FILE **));
    LOAD(int, _fileno, (FILE *));
    LOAD(int64_t, _filelengthi64, (int));
    char *(__cdecl * legacy_name)(char *) = (void *)GetProcAddress(legacy, "tmpnam");
    int(__cdecl * legacy_secure)(char *, size_t) = (void *)GetProcAddress(legacy, "tmpnam_s");
    int(__cdecl * m120_secure)(wchar_t *, size_t) = (void *)GetProcAddress(m120, "_wmktemp_s");
    int(__cdecl * m120_file)(FILE **) = (void *)GetProcAddress(m120, "tmpfile_s");
    CHECK(legacy_name && legacy_secure && m120_secure && m120_file);

    char dir[MAX_PATH], buf[MAX_PATH], expected[MAX_PATH];
    DWORD len = GetTempPathA(MAX_PATH, dir);
    CHECK(len && len < MAX_PATH - 32);
    memcpy(expected, dir, len);
    expected[len] = 'u';
    char *suffix = append(expected + len + 1, GetCurrentProcessId(), 36);
    strcpy(suffix, ".0");
    CHECK(!p_tmpnam_s(buf, MAX_PATH) && !strcmp(buf, expected));
    CHECK(p_tmpnam_s(buf, strlen(expected)) == ERANGE && !buf[0] && *p__errno() == ERANGE);
    suffix[1] = '2';
    HANDLE file = CreateFileA(expected, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE && CloseHandle(file));
    int result = p_tmpnam_s(buf, MAX_PATH);
    CHECK(DeleteFileA(expected));
    suffix[1] = '3';
    CHECK(result == 0 && !strcmp(buf, expected));
    expected[len] = 's';
    suffix[1] = '0';
    char *tls = p_tmpnam(NULL);
    CHECK(tls && !strcmp(tls, expected));
    suffix[1] = '1';
    CHECK(p_tmpnam(buf) == buf && !strcmp(buf, expected));

    wchar_t wide[MAX_PATH];
    DWORD wlen = GetTempPathW(MAX_PATH, wide);
    CHECK(wlen && wlen < MAX_PATH - 32);
    unsigned char odd[2 * MAX_PATH + 2];
    memset(odd, 0x5a, sizeof(odd));
    CHECK(!p__wtmpnam_s((wchar_t *)(odd + 1), MAX_PATH));
    CHECK(odd[0] == 0x5a && odd[sizeof(odd) - 1] == 0x5a);
    memcpy(wide, odd + 1, sizeof(wide));
    CHECK(wide[wlen] == 'x' && wcsrchr(wide, L'.') && !wcscmp(wcsrchr(wide, L'.'), L".0"));
    wchar_t *wtls = p__wtmpnam(NULL);
    CHECK(wtls && wtls[wlen] == 'v' && wcsrchr(wtls, L'.') && !wcscmp(wcsrchr(wtls, L'.'), L".0"));
    strcpy(expected, "\\s");
    strcpy(append(expected + 2, GetCurrentProcessId(), 32), ".");
    CHECK(legacy_name(buf) == buf && !strcmp(buf, expected));

    strcpy(buf, dir);
    strcpy(buf + len, "probe-XXXXXX");
    CHECK(p__mktemp(buf) == buf && buf[len + 6] == 'a');
    CHECK(GetFileAttributesA(buf) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    file = CreateFileA(buf, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE && CloseHandle(file));
    strcpy(expected, dir);
    strcpy(expected + len, "probe-XXXXXX");
    result = p__mktemp_s(expected, strlen(expected) + 1);
    CHECK(DeleteFileA(buf));
    CHECK(!result && expected[len + 6] == 'b' && !strcmp(expected + len + 7, buf + len + 7));
    wcscpy(wide, L"XtmpXXXXXX");
    CHECK(p__wmktemp(wide) == wide && wide[4] == 'a');
    wcscpy(wide, L"XtmpXXXXXX");
    CHECK(!p__wmktemp_s(wide, 11) && wide[4] == 'a');
    Invalid saved_process = p__set_invalid_parameter_handler(process_error);
    Invalid saved = p__set_thread_local_invalid_parameter_handler(invalid);
    result = p_tmpnam_s(NULL, 10);
    int legacy_result = legacy_secure(NULL, 10);
    int m120_result = m120_secure(NULL, 10);
    int file_result = m120_file(NULL);
    p__set_thread_local_invalid_parameter_handler(saved);
    p__set_invalid_parameter_handler(saved_process);
    CHECK(result == EINVAL && invalid_calls == 1);
    CHECK(legacy_result == EINVAL && m120_result == EINVAL && file_result == EINVAL && process_calls == 3);

    char *name = p__tempnam(dir, "long-prefix-");
    wchar_t *wname = p__wtempnam(L".", L"wide-\x03a9-");
    CHECK(name && wname);
    CHECK(strstr(name, "long-prefix-") && wcsstr(wname, L"wide-\x03a9-"));
    CHECK(GetFileAttributesA(name) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(GetFileAttributesW(wname) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    p_free(wname);

    // An explicitly opened delete-on-close file survives _rmtmp.
    // Exclusive creation ensures only the probe's own file can be deleted.
    FILE *ordinary = p_fopen(name, "wbDx");
    CHECK(ordinary && GetFileAttributesA(name) != INVALID_FILE_ATTRIBUTES);
    FILE *a = p_tmpfile(), *b = NULL;
    CHECK(a && !p_tmpfile_s(&b) && b);
    int fd_a = p__fileno(a), fd_b = p__fileno(b);
    CHECK(fd_a >= 0 && fd_b >= 0 && fd_a != fd_b);
    CHECK(p__rmtmp() == 2 && !p__rmtmp());
    CHECK(p__filelengthi64(fd_a) == -1 && *p__errno() == EBADF);
    CHECK(p__filelengthi64(fd_b) == -1 && *p__errno() == EBADF);
    CHECK(GetFileAttributesA(name) != INVALID_FILE_ATTRIBUTES);
    CHECK(!p_fclose(ordinary));
    CHECK(GetFileAttributesA(name) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    p_free(name);
    puts("PASS ucrt_temp");
    return 0;
}
