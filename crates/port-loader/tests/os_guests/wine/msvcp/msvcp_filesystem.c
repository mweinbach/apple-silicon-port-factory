// Exercise both 14.x and TR2 filesystem ABIs with an isolated temporary directory.
#undef _WIN32_WINNT
#include "check.h"

#define RESOLVE(RET, VAR, NAME, ...)                                   \
    RET(WINAPI *VAR)(__VA_ARGS__) = (void *)GetProcAddress(dll, NAME); \
    CHECK(VAR != NULL)

typedef struct {
    uint64_t capacity, free, available;
} Space;

static int modern(const wchar_t *library, const wchar_t *file, const wchar_t *dir) {
    HMODULE dll = LoadLibraryW(library);
    CHECK(dll);
    RESOLVE(int, get_current, "_Current_get", wchar_t *);
    RESOLVE(uint64_t, file_size, "_File_size", const wchar_t *);
    RESOLVE(int, resize_file, "_Resize", const wchar_t *, uint64_t);
    RESOLVE(int64_t, get_time, "_Last_write_time", const wchar_t *);
    RESOLVE(int, set_time, "_Set_last_write_time", const wchar_t *, int64_t);
    RESOLVE(int, status, "_Stat", const wchar_t *, int *);
    RESOLVE(int, same, "_Equivalent", const wchar_t *, const wchar_t *);
    RESOLVE(void *, open_dir, "_Open_dir", wchar_t *, const wchar_t *, int *, int *);
    RESOLVE(wchar_t *, read_dir, "_Read_dir", wchar_t *, void *, int *);
    RESOLVE(void, close_dir, "_Close_dir", void *);
    uint8_t scratch[6], text[2 + sizeof(wchar_t) * MAX_PATH];
    memset(scratch, 0xcc, sizeof scratch);
    memset(text, 0x75, sizeof text);
    int *perm = (void *)(scratch + 1);
    wchar_t *out = (void *)(text + 1);
    CHECK(get_current(out) == 1);
    int mode;
    CHECK(status(NULL, perm) == -1);
    memcpy(&mode, scratch + 1, sizeof mode);
    CHECK(mode == (int)0xcccccccc);
    CHECK(status(dir, perm) == 2);
    CHECK(status(file, perm) == 1);
    memcpy(&mode, scratch + 1, sizeof mode);
    CHECK(mode == 0777 && scratch[0] == 0xcc && scratch[5] == 0xcc);
    CHECK(file_size(NULL) == UINT64_MAX && !file_size(dir));
    CHECK(same(dir, dir) == 1 && same(file, dir) == 0);
    CHECK(same(NULL, NULL) == -1 && same(NULL, file) == 0);
    CHECK(!resize_file(file, 4097) && file_size(file) == 4097);
    CHECK(resize_file(file, UINT64_MAX) == ERROR_NEGATIVE_SEEK && file_size(file) == 4097);
    int64_t ticks = INT64_C(17000000001234560);
    CHECK(set_time(file, ticks) && get_time(file) == ticks && get_time(NULL) == -1);
    int kind = -1, error = -1;
    void *h = open_dir(out, dir, &error, &kind);
    CHECK(h && !error && kind == 1 && text[1]);
    CHECK(read_dir(out, h, &kind) == out && kind == 8 && !text[1] && !text[2]);
    CHECK(text[0] == 0x75 && text[sizeof text - 1] == 0x75);
    close_dir(h);
    CHECK(FreeLibrary(dll));
    return 0;
}

static int legacy(const wchar_t *library, const char *file, const char *dir) {
    HMODULE dll = LoadLibraryW(library);
    CHECK(dll);
    RESOLVE(uint64_t, file_size, "?_File_size@sys@tr2@std@@YA_KPEBD@Z", const char *);
    RESOLVE(int, status, "?_Lstat@sys@tr2@std@@YA?AW4file_type@123@PEBDAEAH@Z", const char *, int *);
    RESOLVE(int, same, "?_Equivalent@sys@tr2@std@@YAHPEBD0@Z", const char *, const char *);
    RESOLVE(int64_t, get_time, "?_Last_write_time@sys@tr2@std@@YA_JPEBD@Z", const char *);
    RESOLVE(void, set_time, "?_Last_write_time@sys@tr2@std@@YAXPEBD_J@Z", const char *, int64_t);
    RESOLVE(Space, space, "?_Statvfs@sys@tr2@std@@YA?AUspace_info@123@PEBD@Z", const char *);
    int code = -1;
    CHECK(status(file, &code) == 2 && !code && file_size(file) == 4097);
    CHECK(status(dir, &code) == 3 && !code);
    CHECK(status(NULL, &code) == 0 && code == ERROR_INVALID_PARAMETER);
    CHECK(!file_size(NULL) && !get_time(NULL));
    CHECK(same(dir, dir) == -1 && same(file, file) == 1);
    CHECK(get_time(file) == 1700000000);
    set_time(file, 1700000007);
    CHECK(get_time(file) == 1700000007);
    Space info = space(dir);
    CHECK(info.capacity && info.capacity >= info.free && info.free >= info.available);
    info = space(NULL);
    CHECK(!info.capacity && !info.free && !info.available);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    char temp[MAX_PATH], dir[MAX_PATH], file[MAX_PATH];
    wchar_t wide_dir[MAX_PATH], wide_file[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "cfs", 0, dir));
    CHECK(DeleteFileA(dir) && CreateDirectoryA(dir, NULL));
    CHECK(GetTempFileNameA(dir, "fsw", 0, file));
    CHECK(MultiByteToWideChar(CP_ACP, 0, dir, -1, wide_dir, MAX_PATH));
    CHECK(MultiByteToWideChar(CP_ACP, 0, file, -1, wide_file, MAX_PATH));
    CHECK(!modern(L"msvcp140.dll", wide_file, wide_dir));
    CHECK(!legacy(L"msvcp110.dll", file, dir));
    CHECK(!modern(L"msvcp_win.dll", wide_file, wide_dir));
    CHECK(!legacy(L"msvcp120.dll", file, dir));
    CHECK(DeleteFileA(file) && RemoveDirectoryA(dir));
    puts("PASS msvcp_filesystem");
    return 0;
}
