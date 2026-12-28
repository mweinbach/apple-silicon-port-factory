#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    USHORT length, maximum;
    WCHAR *buffer;
} unicode;
typedef LONG(WINAPI *directory_fn)(unicode *);
typedef LONG(WINAPI *add_fn)(const unicode *, void **);
typedef LONG(WINAPI *remove_fn)(void *);
typedef LONG(WINAPI *flags_fn)(ULONG);
typedef LONG(WINAPI *acquire_fn)(ULONG, HMODULE);
typedef LONG(WINAPI *lookup_fn)(ULONG, LPCWSTR, ULONG *, const unicode *, HMODULE *);
typedef LONG(WINAPI *full_name_fn)(HMODULE, unicode *);
typedef LONG(WINAPI *dll_path_fn)(LPCWSTR, ULONG, LPWSTR *, LPWSTR *);
typedef LONG(WINAPI *search_fn)(LPWSTR *);
typedef LONG(WINAPI *exe_fn)(LPCWSTR, LPWSTR *);
typedef void(WINAPI *release_fn)(LPWSTR);
#define BIND(var, type, proc)                              \
    type var = (type)(void *)GetProcAddress(ntdll, #proc); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define NOT_FOUND ((LONG)0xc0000135)
#define TOO_SMALL ((LONG)0xc0000023)
#define SENTINEL 0x6a5b4c3du

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll != NULL);
    BIND(get_dir, directory_fn, LdrGetDllDirectory);
    BIND(set_dir, directory_fn, LdrSetDllDirectory);
    BIND(add, add_fn, LdrAddDllDirectory);
    BIND(remove_dir, remove_fn, LdrRemoveDllDirectory);
    BIND(defaults, flags_fn, LdrSetDefaultDllDirectories);
    BIND(dll_path, dll_path_fn, LdrGetDllPath);
    BIND(acquire, acquire_fn, LdrAddRefDll);
    BIND(lookup, lookup_fn, LdrGetDllHandleEx);
    BIND(full_name, full_name_fn, LdrGetDllFullName);
    BIND(search, search_fn, RtlGetSearchPath);
    BIND(exe, exe_fn, RtlGetExePath);
    BIND(mode, flags_fn, RtlSetSearchPathMode);
    BIND(release, release_fn, RtlReleasePath);

    WCHAR buffer[512], expected[512];
    unicode name = {10, 10, L"ntdll-junk"};
    HMODULE found = NULL;
    SetLastError(SENTINEL);
    CHECK(lookup(3, NULL, NULL, &name, &found) == INVALID);
    CHECK(!lookup(1, NULL, NULL, &name, &found) && found == ntdll);
    CHECK(GetLastError() == SENTINEL);
    unicode result = {0, 5, buffer};
    memset(buffer, 0x23, sizeof(buffer));
    CHECK(full_name(ntdll, &result) == TOO_SMALL && result.length == 5);
    CHECK(((BYTE *)buffer)[5] == 0x23);
    result.maximum = sizeof(buffer);
    CHECK(!full_name(ntdll, &result));
    CHECK(GetModuleFileNameW(ntdll, expected, 512) == result.length / 2u);
    CHECK(!wcscmp(buffer, expected));
    CHECK(!lookup(1, NULL, NULL, &result, &found) && found == ntdll);
    CHECK(!full_name(NULL, &result));
    CHECK(GetModuleFileNameW(NULL, expected, 512) == result.length / 2u);
    CHECK(!wcscmp(buffer, expected));

    /* A load is explicit setup. Handle queries must not revive released images. */
    WCHAR dll[] = L"version.dll";
    unicode v = {sizeof(dll) - 2, sizeof(dll), dll};
    CHECK(lookup(1, NULL, NULL, &v, &found) == NOT_FOUND);
    HMODULE fixture = LoadLibraryW(dll);
    CHECK(fixture && !lookup(0, NULL, NULL, &v, &found) && found == fixture);
    CHECK(!acquire(0, fixture) && !lookup(1, NULL, NULL, &v, &found));
    CHECK(FreeLibrary(fixture) && FreeLibrary(fixture));
    CHECK(!lookup(1, NULL, NULL, &v, &found));
    CHECK(FreeLibrary(fixture));
    CHECK(lookup(1, NULL, NULL, &v, &found) == NOT_FOUND);
    CHECK(acquire(0, fixture) == INVALID && full_name(fixture, &result) == NOT_FOUND);
    fixture = LoadLibraryW(dll);
    CHECK(fixture && !lookup(2, NULL, NULL, &v, &found) && found == fixture);
    CHECK(FreeLibrary(fixture) && FreeLibrary(fixture));
    CHECK(!lookup(1, NULL, NULL, &v, &found) && found == fixture);

    WCHAR legacy[] = L"C:\\Legacy\\";
    unicode dir = {sizeof(legacy) - 2, sizeof(legacy), legacy}, reset = {0};
    SetLastError(SENTINEL);
    CHECK(!set_dir(&dir));
    memset(buffer, 0xcc, sizeof(buffer));
    result.maximum = dir.length;
    CHECK(get_dir(&result) == TOO_SMALL && result.length == sizeof(legacy));
    CHECK(buffer[0] == 0 && buffer[1] == 0xcccc);
    result.maximum = sizeof(buffer);
    CHECK(!get_dir(&result) && result.length == dir.length && !wcscmp(buffer, legacy));
    CHECK(GetDllDirectoryW(512, buffer) == dir.length / 2u && !wcscmp(buffer, legacy));
    CHECK(!set_dir(&reset) && defaults(0) == INVALID && GetLastError() == SENTINEL);
    void *cookie = NULL;
    unicode relative = {6, 6, L"bin"};
    CHECK(add(&relative, &cookie) == INVALID && cookie == NULL);
    UINT wlen = GetWindowsDirectoryW(buffer, 512);
    CHECK(wlen > 0 && wlen < 512);
    unicode windows = {(USHORT)(wlen * 2), (USHORT)(wlen * 2 + 2), buffer};
    SetLastError(SENTINEL);
    CHECK(!add(&windows, &cookie) && cookie && GetLastError() == SENTINEL);
    WCHAR *path = NULL, *unknown = (WCHAR *)(uintptr_t)0x9999;
    CHECK(!dll_path(NULL, LOAD_LIBRARY_SEARCH_USER_DIRS, &path, &unknown));
    CHECK(path && !unknown && !wcscmp(path, buffer));
    release(path);
    CHECK(!remove_dir(cookie) && remove_dir(cookie) == INVALID);
    CHECK(GetLastError() == SENTINEL);

    CHECK(mode(0) == INVALID && !mode(1));
    CHECK(!search(&path) && path && wcsstr(path, L";.;"));
    release(path);
    CHECK(!exe(L"bin\\app.exe", &path) && path && wcsstr(path, L";.;"));
    release(path);
    CHECK(!defaults(LOAD_LIBRARY_SEARCH_SYSTEM32));
    CHECK(!dll_path(NULL, 0, &path, &unknown) && path && !unknown);
    UINT n = GetSystemDirectoryW(expected, 512);
    CHECK(n && n < 511 && !wcsncmp(path, expected, n) && path[n] == L'\\' && !path[n + 1]);
    release(path);
    puts("PASS ntdll_loader_path");
    return 0;
}
