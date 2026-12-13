#undef _WIN32_WINNT
#include "check.h"

typedef int(__cdecl *Compare)(const void *, const void *);
typedef int(__cdecl *CompareS)(void *, const void *, const void *);
typedef void(__cdecl *Sort)(void *, size_t, size_t, Compare);
typedef void(__cdecl *SortS)(void *, size_t, size_t, CompareS, void *);
typedef void *(__cdecl *Search)(const void *, const void *, size_t, size_t, Compare);
typedef void *(__cdecl *SearchS)(const void *, const void *, size_t, size_t, CompareS, void *);
typedef void *(__cdecl *Find)(const void *, const void *, unsigned *, size_t, Compare);
typedef int(__cdecl *Split)(const char *, char *, size_t, char *, size_t, char *, size_t, char *, size_t);
typedef int(__cdecl *SplitW)(const WCHAR *, WCHAR *, size_t, WCHAR *, size_t, WCHAR *, size_t, WCHAR *,
                             size_t);
typedef int(__cdecl *Make)(char *, size_t, const char *, const char *, const char *, const char *);
typedef int(__cdecl *MakeW)(WCHAR *, size_t, const WCHAR *, const WCHAR *, const WCHAR *, const WCHAR *);

static int __cdecl order(const void *left, const void *right) {
    int a = *(const int *)left, b = *(const int *)right;
    return (a > b) - (a < b);
}

static int __cdecl with_context(void *ctx, const void *left, const void *right) {
    if (!ctx)
        return order(right, left);
    ++*(int *)ctx;
    return order(left, right);
}

int main(void) {
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
#define NT(name) ((void *)GetProcAddress(nt, #name))
    Sort sort = NT(qsort);
    SortS sort_s = NT(qsort_s);
    Search search = NT(bsearch);
    SearchS search_s = NT(bsearch_s);
    Find find = NT(_lfind);
    Split split = NT(_splitpath_s);
    SplitW split_w = NT(_wsplitpath_s);
    Make make = NT(_makepath_s);
    MakeW make_w = NT(_wmakepath_s);
    void(__cdecl * legacy)(const char *, char *, char *, char *, char *) = NT(_splitpath);
    CHECK(sort && sort_s && search && search_s && find && split && split_w && make && make_w && legacy);
    int data[] = {9, 1, 4, 12, 6, 5, 3, 8, 2, 11, 7, 10};
    unsigned n = 12;
    int key = 4, missing = 18, calls = 0;
    CHECK(find(&key, data, &n, sizeof(int), order) == data + 2 && n == 12);
    CHECK(!find(&missing, data, &n, sizeof(int), order));
    sort(data, n, sizeof(int), order);
    for (int i = 0; i < 12; ++i)
        CHECK(data[i] == i + 1);
    CHECK(search(&key, data, n, sizeof(int), order) == data + 3);
    sort_s(data, n, sizeof(int), with_context, NULL);
    for (int i = 0; i < 12; ++i)
        CHECK(data[i] == 12 - i);
    CHECK(search_s(&key, data, n, sizeof(int), with_context, NULL) == data + 8);
    sort_s(data, n, sizeof(int), with_context, &calls);
    CHECK(calls > 0);
    calls = 0;
    CHECK(!search_s(&missing, data, n, sizeof(int), with_context, &calls) && calls);
    calls = 0;
    sort_s(data, SIZE_MAX, 2, with_context, &calls);
    CHECK(!calls);

    char path[64], drive[3], dir[32], name[32], ext[32];
    CHECK(!make(path, 64, "Q", "abc", "def.a", ".txt"));
    CHECK(!strcmp(path, "Q:abc\\def.a.txt"));
    CHECK(!split(path, drive, 3, dir, 32, name, 32, ext, 5));
    CHECK(!strcmp(drive, "Q:") && !strcmp(dir, "abc\\"));
    CHECK(!strcmp(name, "def.a") && !strcmp(ext, ".txt"));
    CHECK(split(path, drive, 3, dir, 32, name, 32, ext, 4) == 34);
    CHECK(!drive[0] && !dir[0] && !name[0] && !ext[0]);
    legacy(path, drive, NULL, NULL, ext);
    CHECK(!strcmp(drive, "Q:") && !strcmp(ext, ".txt"));
    WCHAR wpath[64], wname[32], wext[12];
    CHECK(!make_w(wpath, 64, L"E:", L"foo/", L"bar", L"x"));
    CHECK(!wcscmp(wpath, L"E:foo/bar.x"));
    CHECK(!split_w(wpath, NULL, 0, NULL, 0, wname, 32, wext, 3));
    CHECK(!wcscmp(wname, L"bar") && !wcscmp(wext, L".x"));
    CHECK(split_w(wpath, NULL, 0, NULL, 0, wname, 32, wext, 2) == 34);
    CHECK(!wname[0] && !wext[0]);
    CHECK(FreeLibrary(nt));
    puts("PASS ntdll_crt_util");
    return 0;
}
