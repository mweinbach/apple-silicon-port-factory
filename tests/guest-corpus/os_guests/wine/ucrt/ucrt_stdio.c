// Win64 UCRT binding probe. Feed only pushed-back newlines to stdin.
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <stdarg.h>

#define BIND(result, name, ...)                                                  \
    result(__cdecl *p_##name)(__VA_ARGS__) = (void *)GetProcAddress(crt, #name); \
    CHECK(p_##name != NULL)

typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef int(__cdecl *Print)(uint64_t, char *, size_t, const char *, void *, va_list);
typedef int(__cdecl *WidePrint)(uint64_t, FILE *, const wchar_t *, void *, va_list);

static volatile int invalid_calls;
static void __cdecl on_invalid(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                               uintptr_t reserved) {
    invalid_calls += (expr || func || file || line || reserved) ? 100 : 1;
}

static int render(Print fn, char *buf, size_t size, const char *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int count = fn(2, buf, size, fmt, NULL, args);
    va_end(args);
    return count;
}

static int write_wide(WidePrint fn, FILE *stream, const wchar_t *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int count = fn(0, stream, fmt, NULL, args);
    va_end(args);
    return count;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    BIND(Invalid, _set_thread_local_invalid_parameter_handler, Invalid);
    BIND(int, _set_errno, int);
    BIND(int *, _errno, void);
    BIND(int, _strerror_s, char *, size_t, const char *);
    BIND(int, _umask_s, int, int *);
    BIND(int, _get_printf_count_output, void);
    BIND(int, _set_printf_count_output, int);
    BIND(int, __stdio_common_vsprintf, uint64_t, char *, size_t, const char *, void *, va_list);
    BIND(int, __stdio_common_vfwprintf, uint64_t, FILE *, const wchar_t *, void *, va_list);
    BIND(int, _getmaxstdio, void);
    BIND(int, _setmaxstdio, int);
    BIND(int, tmpfile_s, FILE **);
    BIND(int, fclose, FILE *);
    BIND(int, fflush, FILE *);
    BIND(void, rewind, FILE *);
    BIND(size_t, fread, void *, size_t, size_t, FILE *);
    BIND(size_t, fwrite, const void *, size_t, size_t, FILE *);
    BIND(int, _fileno, FILE *);
    BIND(int, _setmode, int, int);
    BIND(int, _eof, int);
    BIND(int, fseek, FILE *, long, int);
    BIND(int, fgetc, FILE *);
    BIND(int, feof, FILE *);
    BIND(void, clearerr, FILE *);
    BIND(FILE *, __acrt_iob_func, unsigned);
    BIND(int, ungetc, int, FILE *);
    BIND(wint_t, ungetwc, wint_t, FILE *);
    BIND(char *, gets, char *);
    BIND(char *, gets_s, char *, size_t);
    BIND(wchar_t *, _getws, wchar_t *);
    BIND(wchar_t *, _getws_s, wchar_t *, size_t);
    BIND(int, _putws, const wchar_t *);
    BIND(void, _wperror, const wchar_t *);
    BIND(int, __conio_common_vcprintf, uint64_t, const char *, void *, va_list);
    BIND(int, __conio_common_vcprintf_p, uint64_t, const char *, void *, va_list);
    BIND(int, __conio_common_vcprintf_s, uint64_t, const char *, void *, va_list);
    BIND(int, __conio_common_vcwprintf, uint64_t, const wchar_t *, void *, va_list);
    BIND(int, __conio_common_vcwprintf_p, uint64_t, const wchar_t *, void *, va_list);
    BIND(int, __conio_common_vcwprintf_s, uint64_t, const wchar_t *, void *, va_list);

    Invalid previous = p__set_thread_local_invalid_parameter_handler(on_invalid);
    char buf[64];
    CHECK(!p__set_errno(ENOENT));
    CHECK(!p__strerror_s(buf, sizeof(buf), "dir"));
    CHECK(!strcmp(buf, "dir: No such file or directory\n"));
    int saved, prior = -1;
    CHECK(!p__umask_s(0x80, &saved));
    CHECK(p__umask_s(1, &prior) == EINVAL && prior == -1 && invalid_calls == 1);
    CHECK(!p__umask_s(saved, &prior) && prior == 0x80);

    FILE *input = p___acrt_iob_func(0);
    CHECK(input);
    CHECK(p_ungetc('\n', input) == '\n' && p_gets_s(buf, 1) == buf && buf[0] == 0);
    CHECK(p_ungetc('\n', input) == '\n' && p_gets(buf) == buf && buf[0] == 0);
    unsigned char odd[12];
    memset(odd, 0xcc, sizeof(odd));
    wchar_t *w = (wchar_t *)(odd + 1);
    CHECK(p_ungetwc(L'\n', input) == L'\n' && p__getws_s(w, 1) == w);
    CHECK(odd[0] == 0xcc && !odd[1] && !odd[2] && odd[3] == 0xcc);
    CHECK(p_ungetwc(L'\n', input) == L'\n' && p__getws(w) == w);
    CHECK(p__putws(NULL) == WEOF && *p__errno() == EINVAL && invalid_calls == 2);

    CHECK(p__get_printf_count_output() == 0);
    int written = -1;
    CHECK(render(p___stdio_common_vsprintf, buf, sizeof(buf), "xy%n", &written) == -1);
    CHECK(written == -1 && *p__errno() == EINVAL && invalid_calls == 3);
    CHECK(!p__set_printf_count_output(-1) && p__get_printf_count_output() == 1);
    memset(odd, 0xcc, sizeof(odd));
    CHECK(render(p___stdio_common_vsprintf, buf, sizeof(buf), "%d:%.1f%n-%I64nX", 23, 1.5, &written,
                 (void *)(odd + 1)) == 8);
    int64_t wide_count = -1;
    memcpy(&wide_count, odd + 1, sizeof(wide_count));
    CHECK(!strcmp(buf, "23:1.5-X") && written == 6 && wide_count == 7);
    CHECK(odd[0] == 0xcc && odd[9] == 0xcc);
    CHECK(p__set_printf_count_output(0) == 1 && !p__get_printf_count_output());

    // Empty output is valid even without an attached console.
    CHECK(p___conio_common_vcprintf(0, "", NULL, NULL) == 0);
    CHECK(p___conio_common_vcwprintf(0, L"", NULL, NULL) == 0);
    CHECK(p___conio_common_vcprintf_s(0, "%Q", NULL, NULL) == -1);
    CHECK(p___conio_common_vcwprintf_s(0, L"%Q", NULL, NULL) == -1);
    CHECK(p___conio_common_vcprintf_p(0, "%2$d", NULL, NULL) == -1);
    CHECK(p___conio_common_vcwprintf_p(0, L"%2$d", NULL, NULL) == -1);
    CHECK(invalid_calls == 7 && *p__errno() == EINVAL);
    CHECK(render(p___stdio_common_vsprintf, buf, sizeof(buf), "%.0f/%.0f", 0.5, 2.5) == 3);
    CHECK(!strcmp(buf, "1/3"));

    int initial = p__getmaxstdio();
    CHECK(initial == 512);
    CHECK(p__setmaxstdio(8193) == -1 && *p__errno() == EINVAL && invalid_calls == 8);
    CHECK(p__setmaxstdio(4) == 4);
    FILE *file = NULL, *full = (FILE *)(uintptr_t)1;
    CHECK(!p_tmpfile_s(&file) && file);
    CHECK(p_tmpfile_s(&full) == EMFILE && !full);
    CHECK(p__setmaxstdio(3) == -1 && p__getmaxstdio() == 4 && invalid_calls == 8);
    CHECK(write_wide(p___stdio_common_vfwprintf, file, L"\u03a9%cX\n", 0) == 4);
    p_rewind(file);
    unsigned char raw[8], expected[8] = {0xa9, 3, 0, 0, 'X', 0, 10, 0};
    CHECK(p_fread(raw, 1, sizeof(raw), file) == sizeof(raw));
    CHECK(!memcmp(raw, expected, sizeof(raw)));
    CHECK(!p_fclose(file));
    CHECK(!p_tmpfile_s(&file) && file);
    const unsigned char text[7] = {'f', 'o', 'o', 0x1a, '\r', '\n', 'x'};
    CHECK(p_fwrite(text, 1, sizeof(text), file) == sizeof(text));
    // _setmode must follow an explicit flush of buffered binary writes.
    CHECK(!p_fflush(file));
    p_rewind(file);
    CHECK(p_fread(raw, 1, sizeof(raw), file) == sizeof(text));
    CHECK(!memcmp(raw, text, sizeof(text)));
    int fd = p__fileno(file);
    CHECK(fd >= 0 && p__setmode(fd, 0x4000) == 0x8000);
    p_rewind(file);
    CHECK(p_fread(raw, 1, sizeof(raw), file) == 3 && !memcmp(raw, "foo", 3));
    CHECK(p_feof(file) && p__eof(fd));
    p_clearerr(file);
    CHECK(!p_feof(file) && p_fgetc(file) == EOF);
    CHECK(p_ungetc('!', file) == '!' && p_fgetc(file) == '!');
    CHECK(!p_fseek(file, 4, SEEK_SET));
    CHECK(p_fgetc(file) == '\n' && p_fgetc(file) == 'x');
    CHECK(!p_fclose(file));
    CHECK(p__setmaxstdio(3) == 3 && p__setmaxstdio(initial) == initial);
    CHECK(p__set_thread_local_invalid_parameter_handler(previous) == on_invalid);
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_stdio");
    return 0;
}
