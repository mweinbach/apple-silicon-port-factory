// Exercise CRT-specific Win64 validation through the public DLL exports.
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *SetInvalid)(Invalid);
static volatile int process_calls, local_calls, bad_args;

static void __cdecl process_handler(const wchar_t *expr, const wchar_t *fn, const wchar_t *file,
                                    unsigned line, uintptr_t reserved) {
    if (expr || fn || file || line || reserved)
        ++bad_args;
    ++process_calls;
}

static void __cdecl local_handler(const wchar_t *expr, const wchar_t *fn, const wchar_t *file, unsigned line,
                                  uintptr_t reserved) {
    (void)expr;
    (void)fn;
    (void)file;
    (void)line;
    (void)reserved;
    ++local_calls;
}

#define BIND(result, name, ...)                                                  \
    result(__cdecl *p_##name)(__VA_ARGS__) = (void *)GetProcAddress(crt, #name); \
    CHECK(p_##name)
#define REJECT(expr, value, expected)                                    \
    do {                                                                 \
        int before = process_calls;                                      \
        *crt_errno = 0;                                                  \
        CHECK((expr) == (value));                                        \
        CHECK(*crt_errno == (expected));                                 \
        CHECK(process_calls == before + 1 && !local_calls && !bad_args); \
    } while (0)

static int exercise(HMODULE crt, int crtdll, int versioned) {
    BIND(int *, _errno, void);
    BIND(FILE *, tmpfile, void);
    BIND(FILE *, fopen, const char *, const char *);
    BIND(FILE *, _fsopen, const char *, const char *, int);
    BIND(FILE *, freopen, const char *, const char *, FILE *);
    BIND(int, _fileno, FILE *);
    BIND(int, _setmode, int, int);
    BIND(int, _pclose, FILE *);
    BIND(int, fclose, FILE *);
    BIND(int, setvbuf, FILE *, char *, int, size_t);
    BIND(void, setbuf, FILE *, char *);
    BIND(char *, gets, char *);
    BIND(int, puts, const char *);
    BIND(int, fputs, const char *, FILE *);
    BIND(int, fputc, int, FILE *);
    BIND(unsigned short, fputwc, unsigned short, FILE *);
    BIND(int, putc, int, FILE *);
    BIND(int, fseek, FILE *, long, int);
    BIND(size_t, fread, void *, size_t, size_t, FILE *);
    int *crt_errno = p__errno();
    CHECK(crt_errno);

    REJECT(p__setmode(-2, 0), -1, EINVAL);
    REJECT(p__setmode(-2, 0x4000), -1, EBADF);
    REJECT(p_fopen(NULL, "rb"), NULL, EINVAL);
    REJECT(p__fsopen("input", "?", 0x40), NULL, EINVAL);
    REJECT(p_freopen(NULL, NULL, NULL), NULL, EINVAL);
    REJECT(p_fclose(NULL), -1, EINVAL);
    REJECT(p__pclose(NULL), -1, EINVAL);
    REJECT(p_setvbuf(NULL, NULL, 4, 0), -1, EINVAL);
    REJECT(p_gets(NULL), NULL, EINVAL);
    REJECT(p_puts(NULL), -1, EINVAL);
    REJECT(p_fputs("x", NULL), -1, EINVAL);
    REJECT(p_putc(3, NULL), -1, EINVAL);
    REJECT(p_fputwc(3, NULL), 0xffff, EINVAL);

    int callbacks = process_calls;
    FILE *stream = p_tmpfile();
    CHECK(stream);
    int fd = p__fileno(stream);
    CHECK(fd >= 0 && p__pclose(stream) == -1 && *crt_errno == EBADF);
    CHECK(p__fileno(stream) == fd && process_calls == callbacks);
    CHECK(p__setmode(fd, 0x20000) == 0x8000);
    CHECK(p__setmode(fd, 0x40000) == 0x10000);
    CHECK(p__setmode(fd, 0x8000) == 0x10000);
    CHECK(!p_setvbuf(stream, NULL, 4, 0));
    p_setbuf(stream, NULL);
    CHECK(p_fputc(0x1f9, stream) == 0xf9);
    CHECK(p_fputwc(0x00fe, stream) == 0x00fe);
    CHECK(p_putc('!', stream) == '!');
    CHECK(!p_fseek(stream, 0, 0));
    unsigned char bytes[10];
    memset(bytes, 0x5a, sizeof(bytes));
    CHECK(p_fread(bytes + 1, 1, 4, stream) == 4);
    CHECK(!memcmp(bytes, "\x5a\xf9\xfe\0!\x5a", 6));
    CHECK(process_calls == callbacks && !bad_args && !local_calls);

    if (!crtdll) {
        BIND(int, _sopen_s, int *, const char *, int, int, int);
        BIND(int, _wsopen_s, int *, const wchar_t *, int, int, int);
        BIND(int, fopen_s, FILE **, const char *, const char *);
        BIND(int, _wfopen_s, FILE **, const wchar_t *, const wchar_t *);
        BIND(int, freopen_s, FILE **, const char *, const char *, FILE *);
        BIND(int, _wfreopen_s, FILE **, const wchar_t *, const wchar_t *, FILE *);
        BIND(int, _wcserror_s, wchar_t *, size_t, int);
        BIND(int, __wcserror_s, wchar_t *, size_t, const wchar_t *);
        BIND(int, _putws, const wchar_t *);
        BIND(int, fputws, const wchar_t *, FILE *);
        BIND(wchar_t *, _getws, wchar_t *);
        memset(bytes, 0x5a, sizeof(bytes));
        FILE **out = (FILE **)(bytes + 1);
        REJECT(p_fopen_s(out, NULL, "rb"), EINVAL, EINVAL);
        REJECT(p__wfopen_s(out, L"input", NULL), EINVAL, EINVAL);
        REJECT(p_freopen_s(out, "input", "rb", NULL), EINVAL, EINVAL);
        REJECT(p__wfreopen_s(out, L"", L"rb", stream), EINVAL, EINVAL);
        for (size_t i = 0; i < sizeof(bytes); ++i)
            CHECK(bytes[i] == 0x5a);
        REJECT(p__sopen_s((int *)(bytes + 1), NULL, 0, 0x40, 0), EINVAL, EINVAL);
        CHECK(!memcmp(bytes, "\x5a\xff\xff\xff\xff\x5a", 6));
        REJECT(p__wsopen_s((int *)(bytes + 1), L"input", 0x100, 0x40, 1), EINVAL, EINVAL);
        REJECT(p__wcserror_s(NULL, 1, 0), EINVAL, EINVAL);
        REJECT(p__putws(NULL), 0xffff, EINVAL);
        REJECT(p_fputws(L"x", NULL), -1, EINVAL);
        REJECT(p__getws(NULL), NULL, EINVAL);
        wchar_t *small = (wchar_t *)(bytes + 1);
        if (!versioned) {
            BIND(int, strerror_s, char *, size_t, int);
            callbacks = process_calls;
            *crt_errno = 0;
            CHECK(p_strerror_s(NULL, 1, 0) == EINVAL && *crt_errno == EINVAL);
            CHECK(p_strerror_s((char *)(bytes + 1), 0, 1) == EINVAL);
            CHECK(process_calls == callbacks && !local_calls);
            REJECT(p___wcserror_s(small, 1, NULL), ERANGE, ERANGE);
            CHECK(!memcmp(bytes, "\x5a\xff\xff\xff\xff\x5a", 6));
        } else {
            *crt_errno = ENOENT;
            callbacks = process_calls;
            CHECK(!p___wcserror_s(small, 4, L"P"));
            CHECK(*crt_errno == ENOENT && process_calls == callbacks);
            CHECK(!memcmp(bytes + 1, L"P: ", 8) && bytes[0] == 0x5a && bytes[9] == 0x5a);
        }
    }
    if (versioned) {
        BIND(int, strerror_s, char *, size_t, int);
        BIND(int, _strerror_s, char *, size_t, const char *);
        BIND(int, _umask_s, int, int *);
        BIND(char *, gets_s, char *, size_t);
        BIND(wchar_t *, _getws_s, wchar_t *, size_t);
        BIND(size_t, fread_s, void *, size_t, size_t, size_t, FILE *);
        BIND(size_t, _fread_nolock_s, void *, size_t, size_t, size_t, FILE *);
        BIND(int, _putc_nolock, int, FILE *);
        BIND(int, _fclose_nolock, FILE *);
        REJECT(p_strerror_s(NULL, 8, 1), EINVAL, EINVAL);
        REJECT(p__strerror_s(NULL, 8, NULL), EINVAL, EINVAL);
        REJECT(p__umask_s(1, (int *)(bytes + 1)), EINVAL, EINVAL);
        REJECT(p_gets_s(NULL, 1), NULL, ERANGE);
        REJECT(p__getws_s((wchar_t *)(bytes + 1), 0), NULL, ERANGE);
        REJECT(p__putc_nolock(12, NULL), -1, EINVAL);
        memset(bytes, 0x5a, sizeof(bytes));
        REJECT(p_fread_s(bytes + 1, 4, 1, 4, NULL), 0, EINVAL);
        CHECK(!memcmp(bytes, "\x5a\0\0\0\0\x5a", 6));
        CHECK(!p_fseek(stream, 0, 0));
        CHECK(p__fread_nolock_s(bytes + 1, 4, 1, 4, stream) == 4);
        CHECK(!memcmp(bytes, "\x5a\xf9\xfe\0!\x5a", 6));
        CHECK(!p__fclose_nolock(stream));
    } else {
        CHECK(!p_fclose(stream));
    }
    CHECK(!local_calls && !bad_args);
    return 0;
}

int main(void) {
    const char *dlls[] = {"crtdll.dll",   "msvcrt.dll",   "msvcr80.dll", "msvcr90.dll",
                          "msvcr100.dll", "msvcr110.dll", "msvcr120.dll"};
    HMODULE ucrt = LoadLibraryA("ucrtbase.dll");
    CHECK(ucrt);
    SetInvalid set_global = (void *)GetProcAddress(ucrt, "_set_invalid_parameter_handler");
    SetInvalid set_local = (void *)GetProcAddress(ucrt, "_set_thread_local_invalid_parameter_handler");
    CHECK(set_global && set_local);
    Invalid global = set_global(process_handler), local = set_local(local_handler);
    for (int i = 0; i < 7; ++i) {
        HMODULE crt = LoadLibraryA(dlls[i]);
        CHECK(crt);
        if (exercise(crt, i == 0, i >= 2)) {
            fprintf(stderr, "legacy validation provider %s\n", dlls[i]);
            return 1;
        }
        CHECK(FreeLibrary(crt));
    }
    CHECK(set_global(global) == process_handler && set_local(local) == local_handler);
    // 13 checks shared by all providers, 10 more outside CRTDLL,
    // one pre-80 ERANGE check and seven additional checks on VC80–120.
    CHECK(!local_calls && !bad_args && process_calls == 7 * 13 + 6 * 10 + 1 + 5 * 7);
    CHECK(FreeLibrary(ucrt));
    puts("PASS legacy_validation");
    return 0;
}
