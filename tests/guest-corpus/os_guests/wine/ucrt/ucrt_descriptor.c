// Isolated Win64 descriptor lifetime, validation and buffering checks.
// Uses only the null device, an anonymous CRT file and an anonymous pipe.
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <fcntl.h>

#define BIND(result, name, ...)                                                  \
    result(__cdecl *p_##name)(__VA_ARGS__) = (void *)GetProcAddress(crt, #name); \
    CHECK(p_##name != NULL)

typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static volatile unsigned calls;

static void __cdecl on_invalid(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                               uintptr_t reserved) {
    calls += (expr || func || file || line || reserved) ? 100 : 1;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    BIND(Invalid, _set_thread_local_invalid_parameter_handler, Invalid);
    BIND(int *, _errno, void);
    BIND(int, _wopen, const wchar_t *, int, ...);
    BIND(int, _close, int);
    BIND(int, _dup, int);
    BIND(int, _isatty, int);
    BIND(intptr_t, _get_osfhandle, int);
    BIND(int, _pipe, int *, unsigned, int);
    BIND(int, _read, int, void *, unsigned);
    BIND(int, _write, int, const void *, unsigned);
    BIND(int, _eof, int);
    BIND(int, _commit, int);
    BIND(int, _setmode, int, int);
    BIND(int, _pclose, FILE *);
    BIND(int, _fileno, FILE *);
    BIND(int64_t, _lseeki64, int, int64_t, int);
    BIND(int, _flushall, void);
    BIND(int, tmpfile_s, FILE **);
    BIND(int, fflush, FILE *);
    BIND(int, fclose, FILE *);
    BIND(size_t, fwrite, const void *, size_t, size_t, FILE *);
    BIND(int, fgetc, FILE *);
    BIND(int, ungetc, int, FILE *);
    BIND(void, rewind, FILE *);

    Invalid old = p__set_thread_local_invalid_parameter_handler(on_invalid);
    CHECK(!p__isatty(-1) && *p__errno() == EBADF && calls == 1);
    CHECK(p__setmode(-1, 0) == -1 && *p__errno() == EINVAL && calls == 2);
    CHECK(p__setmode(-1, _O_TEXT) == -1 && *p__errno() == EBADF && calls == 3);
    CHECK(p__commit(-1) == -1 && *p__errno() == EBADF && calls == 4);
    CHECK(p__pclose(NULL) == -1 && *p__errno() == EINVAL && calls == 5);

    int device = p__wopen(L"NUL", _O_RDWR | _O_BINARY, 0);
    CHECK(device >= 0 && p__isatty(device));
    HANDLE h = (HANDLE)p__get_osfhandle(device);
    CHECK(h && h != INVALID_HANDLE_VALUE && GetFileType(h) == FILE_TYPE_CHAR);
    int copy = p__dup(device);
    CHECK(copy >= 0 && copy != device && p__isatty(copy));
    CHECK(!p__close(device));
    CHECK(p__write(copy, "abc", 3) == 3);
    unsigned char data[10];
    memset(data, 0xcc, sizeof(data));
    CHECK(p__read(copy, data + 1, 8) == 0 && data[1] == 0xcc);
    CHECK(!p__close(copy));

    int start = p__flushall();
    CHECK(start >= 3);
    FILE *file = NULL;
    CHECK(!p_tmpfile_s(&file) && file);
    int fd = p__fileno(file);
    CHECK(fd >= 0 && !p__isatty(fd));
    CHECK(p__pclose(file) == -1 && *p__errno() == EBADF && calls == 5);
    CHECK(p_fwrite("abcdef", 1, 6, file) == 6);
    CHECK(!p_fflush(file) && !p__commit(fd));
    p_rewind(file);
    CHECK(p_fgetc(file) == 'a' && p_ungetc('!', file) == '!');
    CHECK(!p__lseeki64(fd, 0, SEEK_SET));
    CHECK(!p_fflush(file) && p_fgetc(file) == 'b');
    CHECK(p__flushall() == start + 1);
    CHECK(p_fgetc(file) == 'a');
    CHECK(!p_fclose(file) && p__flushall() == start);

    int pipe[2];
    CHECK(p__pipe(pipe, 256, _O_TEXT) == 0);
    CHECK(!p__isatty(pipe[0]) && !p__isatty(pipe[1]));
    CHECK(p__write(pipe[1], "a\x1az\n", 4) == 4);
    CHECK(!p__close(pipe[1]));
    CHECK(p__read(pipe[0], data + 1, 8) == 1 && data[1] == 'a');
    CHECK(p__eof(pipe[0]) && !p__read(pipe[0], data + 1, 8));
    CHECK(data[0] == 0xcc && data[9] == 0xcc);
    CHECK(!p__close(pipe[0]));
    CHECK(calls == 5 && p__set_thread_local_invalid_parameter_handler(old) == on_invalid);
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_descriptor");
    return 0;
}
