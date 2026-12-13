/* Disposable guest-local fixture for all Win64 CRT stat records. */
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <stddef.h>
#include <sys/stat.h>

#define CONFIRM(type, size, offset, first)                                     \
    _Static_assert(sizeof(struct type) == (size), "Win64 record size");        \
    _Static_assert(offsetof(struct type, st_size) == (offset), "size offset"); \
    _Static_assert(offsetof(struct type, st_atime) == (first), "first time offset")
CONFIRM(_stat32, 36, 20, 24);
CONFIRM(_stat32i64, 48, 24, 32);
CONFIRM(_stat64i32, 48, 20, 24);
CONFIRM(_stat64, 56, 24, 32);

typedef int(__cdecl *path_a)(const char *, void *);
typedef int(__cdecl *path_w)(const wchar_t *, void *);
typedef int(__cdecl *fd_call)(int, void *);
typedef void(__cdecl *handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static volatile unsigned invalids;
static void __cdecl invalid(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++invalids;
}
#define GET(h, name) (void *)GetProcAddress((h), (name))
#define CHECK_LAYOUT(h, prefix, suffix, type)                                                     \
    do {                                                                                          \
        struct type value;                                                                        \
        unsigned char bytes[sizeof(value) + 2];                                                   \
        path_a a = GET(h, prefix "_stat" suffix);                                                 \
        path_w w = GET(h, prefix "_wstat" suffix);                                                \
        fd_call f = GET(h, prefix "_fstat" suffix);                                               \
        CHECK(a && w && f);                                                                       \
        for (int i = 0; i < 3; ++i) {                                                             \
            memset(bytes, 0xa5, sizeof(bytes));                                                   \
            int r = i == 0 ? a(name, bytes + 1) : i == 1 ? w(wide, bytes + 1) : f(fd, bytes + 1); \
            CHECK(!r && bytes[0] == 0xa5 && bytes[sizeof(bytes) - 1] == 0xa5);                    \
            memcpy(&value, bytes + 1, sizeof(value));                                             \
            CHECK(value.st_size == 7 && value.st_nlink == 1);                                     \
            CHECK(value.st_mode == (0x8000 | 0666) && value.st_ino == 0);                         \
            CHECK(value.st_rdev == value.st_dev);                                                 \
            CHECK(value.st_dev == (i == 2 ? 0u : drive));                                         \
            CHECK(value.st_mtime > 0 && value.st_uid == 0 && value.st_gid == 0);                  \
        }                                                                                         \
    } while (0)
#define PROFILE(h, prefix)                            \
    do {                                              \
        CHECK_LAYOUT(h, prefix, "32", _stat32);       \
        CHECK_LAYOUT(h, prefix, "32i64", _stat32i64); \
        CHECK_LAYOUT(h, prefix, "64i32", _stat64i32); \
        CHECK_LAYOUT(h, prefix, "64", _stat64);       \
    } while (0)

static int inspect(HMODULE u, HMODULE vc, HMODULE pre, int fd, const wchar_t *dir, const wchar_t *wide) {
    char name[4 * MAX_PATH];
    CHECK(WideCharToMultiByte(CP_UTF8, 0, wide, -1, name, sizeof(name), NULL, NULL) > 0);
    CHECK(wide[1] == L':' && dir[wcslen(dir) - 1] == L'\\');
    unsigned drive = ((unsigned)wide[0] & ~32u) - 'A';
    PROFILE(u, "");
    PROFILE(u, "_o_");
    PROFILE(vc, "");
    CHECK_LAYOUT(pre, "", "i64", _stat64);
    CHECK_LAYOUT(pre, "", "", _stat64i32);
    path_w modern = GET(u, "_o__wstat64");
    path_w old = GET(pre, "_wstat64");
    path_w vc_stat = GET(vc, "_wstat64");
    path_a narrow = GET(u, "_stat64");
    fd_call file = GET(u, "_o__fstat64");
    int *(__cdecl * status)(void) = GET(u, "_errno");
    handler(__cdecl * set)(handler) = GET(u, "_set_thread_local_invalid_parameter_handler");
    CHECK(modern && old && vc_stat && narrow && file && status && set);
    struct _stat64 out;
    CHECK(!modern(dir, &out) && (out.st_mode & 0xf000) == 0x4000 && out.st_size == 0);
    CHECK(old(dir, &out) == -1 && vc_stat(dir, &out) == -1);
    CHECK(!modern(L"NUL", &out) && out.st_mode == 0x2000 && out.st_dev == (unsigned)-1);
    int *e = status();
    CHECK(e);
    memset(&out, 0xa5, sizeof(out));
    CHECK(narrow("C:", &out) == -1 && *e == ENOENT);
    CHECK(out.st_mode == 0 && out.st_size == 0);
    handler saved = set(invalid);
    CHECK(modern(NULL, &out) == -1 && *e == EINVAL);
    CHECK(narrow(name, NULL) == -1 && *e == EINVAL);
    CHECK(file(-1, &out) == -1 && *e == EBADF);
    CHECK(file(fd, NULL) == -1 && *e == EINVAL);
    CHECK(file(-2, &out) == -1 && *e == EBADF);
    CHECK(set(saved) == invalid && invalids == 4);

    unsigned char *base = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(base);
    unsigned char *edge = base + 0x1000;
    DWORD protection;
    CHECK(VirtualProtect(edge, 0x1000, PAGE_NOACCESS, &protection));
    CHECK(!file(fd, edge - sizeof(out)));
    memcpy(&out, edge - sizeof(out), sizeof(out));
    CHECK(out.st_size == 7);
    CHECK(file(fd, edge - sizeof(out) + 1) == -1 && *e == EFAULT);
    CHECK(VirtualFree(base, 0, MEM_RELEASE));
    return 0;
}

int main(void) {
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    HMODULE vc = LoadLibraryW(L"msvcr120.dll");
    HMODULE pre = LoadLibraryW(L"msvcrt.dll");
    CHECK(u && vc && pre);
    int(__cdecl * open_w)(const wchar_t *, int, int, ...) = GET(u, "_wsopen");
    int(__cdecl * write_fd)(int, const void *, unsigned) = GET(u, "_write");
    int(__cdecl * close_fd)(int) = GET(u, "_close");
    CHECK(open_w && write_fd && close_fd);
    wchar_t dir[MAX_PATH], wide[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"ust", 0, wide));
    int fd = open_w(wide, 0x8002, 0x40, 0);
    int rc = 1;
    if (fd >= 0) {
        if (write_fd(fd, "1234567", 7) == 7)
            rc = inspect(u, vc, pre, fd, dir, wide);
        CHECK(close_fd(fd) == 0);
    }
    CHECK(DeleteFileW(wide));
    CHECK(FreeLibrary(pre) && FreeLibrary(vc) && FreeLibrary(u));
    CHECK(!rc);
    puts("PASS ucrt_stat");
    return 0;
}
