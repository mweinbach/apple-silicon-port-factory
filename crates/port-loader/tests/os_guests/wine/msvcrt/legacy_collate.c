// Exercise Win64 collation and sort-key validation from each CRT.
// Valid writes and bounded reads end at a guest guard-page boundary.
#undef _WIN32_WINNT
#include "check.h"

typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *SetInvalid)(Invalid);
static volatile unsigned process, thread, bad;
static int *(__cdecl *err)(void);
static int(__cdecl *locale_mode)(int);
static void __cdecl local(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e || locale_mode(0) < 1)
        ++bad;
    ++thread;
}
static void __cdecl global(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e || locale_mode(0) < 1)
        ++bad;
    ++process;
}
#define GET(n) ((void *)GetProcAddress(lib, n))
#define BAD(expr)                         \
    do {                                  \
        unsigned x = process, y = thread; \
        *err() = 0;                       \
        CHECK((expr));                    \
        CHECK(*err() == 22);              \
        CHECK(process == x + (v < 140));  \
        CHECK(thread == y + (v == 140));  \
        CHECK(!bad);                      \
    } while (0)
static int run(HMODULE lib, unsigned v, char *edge) {
    CHECK(lib);
    size_t(__cdecl * key)(char *, const char *, size_t) = GET("strxfrm");
    size_t(__cdecl * wk)(wchar_t *, const wchar_t *, size_t) = GET("wcsxfrm");
    int(__cdecl * compare)(const char *, const char *) = GET("strcoll");
    int(__cdecl * wc)(const wchar_t *, const wchar_t *) = GET("wcscoll");
    int(__cdecl * lead)(const char *, const char *) = GET("_ismbslead");
    int(__cdecl * trail)(const char *, const char *) = GET("_ismbstrail");
    int(__cdecl * kind)(const char *, size_t) = GET("_mbsbtype");
    CHECK(key && wk && compare && wc && lead && trail && kind);
    size_t huge = ((size_t)INT32_MAX) + 1;
    unsigned p = process, t = thread;
    CHECK(compare("a", "b") < 0 && wc(L"b", L"a") > 0);
    const char a[] = "a";
    CHECK(!lead(a, a));
    CHECK(kind("A", 0) == 0);
    CHECK(p == process && t == thread);
    memset(edge - 16, 0x6c, 16);
    BAD(key(edge - 4, "X", huge) == INT32_MAX);
    BAD(wk((void *)(edge - 8), L"Y", SIZE_MAX) == INT32_MAX);
    CHECK(!memcmp(edge - 8, "llllllll", 8));
    BAD(compare(NULL, "a") == INT32_MAX);
    BAD(wc(NULL, L"a") == INT32_MAX);
    BAD(!lead(NULL, NULL));
    BAD(!trail("xyz", NULL));
    BAD(kind(NULL, 0) == -1);
    if (v == 20)
        return 0;
    void *(__cdecl * create)(int, const char *) = GET("_create_locale");
    void(__cdecl * release)(void *) = GET("_free_locale");
    size_t(__cdecl * nkey)(char *, const char *, size_t, void *) = GET("_strxfrm_l");
    size_t(__cdecl * wkey)(wchar_t *, const wchar_t *, size_t, void *) = GET("_wcsxfrm_l");
    int(__cdecl * nc)(const char *, const char *, size_t, void *) = GET("_strncoll_l");
    int(__cdecl * wci)(const wchar_t *, const wchar_t *, size_t, void *) = GET("_wcsnicoll_l");
    int(__cdecl * mc)(const char *, const char *, size_t, void *) = GET("_mbsnbcoll_l");
    int(__cdecl * ic)(const char *, const char *, void *) = GET("_mbsicoll_l");
    int(__cdecl * wcni)(const wchar_t *, const wchar_t *, size_t) = GET("_wcsnicoll");
    int(__cdecl * nci)(const char *, const char *, size_t) = GET("_strnicoll");
    int(__cdecl * mci)(const char *, const char *, size_t) = GET("_mbsnbicoll");
    int(__cdecl * islead)(const char *, const char *, void *) = GET("_ismbslead_l");
    int(__cdecl * istrail)(const char *, const char *, void *) = GET("_ismbstrail_l");
    int(__cdecl * type)(const char *, size_t, void *) = GET("_mbsbtype_l");
    CHECK(create && release && nkey && wkey && nc && wci && mc && ic && wcni && nci && mci);
    CHECK(islead && istrail && type);
    void *c = create(0, "C"), *de = create(0, "de-DE"), *ja = create(2, "ja-JP");
    CHECK(c && de && ja);
    p = process;
    t = thread;
    char *dest = edge - 4;
    CHECK(nkey(NULL, "xyz", 0, c) == 3);
    CHECK(nkey(dest, "xyz", 2, c) == 3 && !memcmp(dest, "xyll", 4));
    CHECK(nkey(dest, "xyz", 4, c) == 3 && !memcmp(dest, "xyz", 4));
    memcpy(dest, "abcd", 4);
    CHECK(!nc(dest, "abcd!", 4, c) && !mc(dest, "abcd!", 4, c));
    wchar_t *w = (void *)(edge - 8);
    CHECK(wkey(w, L"Abc", 4, c) == 3 && !memcmp(w, L"Abc", 8));
    CHECK(!wci(w, L"ABC", INT32_MAX, c));
    memcpy(w, L"ABCD", 8);
    CHECK(!wci(w, L"abcd", 4, c));
    unsigned char pack[12];
    memset(pack, 0xcd, sizeof(pack));
    wchar_t *odd = (void *)(pack + 1);
    CHECK(wkey(odd, L"Abc", 5, c) == 3);
    CHECK(!memcmp(odd, L"Abc\0", 10) && pack[0] == 0xcd && pack[11] == 0xcd);
    CHECK(!wci(odd, L"aBc", 3, c));
    CHECK(!nc(NULL, NULL, 0, c) && !wci(NULL, NULL, 0, c) && !mc(NULL, NULL, 0, c));
    CHECK(!ic("ABC", "abc", c));
    const char pair[] = "\x82\xa0";
    CHECK(islead(pair, pair, ja) == -1 && istrail(pair, pair + 1, ja) == -1);
    CHECK(type(pair, 0, ja) == 1 && type(pair, 1, ja) == 2);
    size_t need = nkey(NULL, "cab", 0, de);
    CHECK(need > 1 && need < 128);
    char out[140];
    memset(out, 0x3c, sizeof out);
    *err() = 0;
    CHECK(nkey(out, "cab", 1, de) == need && *err() == 34 && !out[0] && out[1] == 0x3c);
    CHECK(nkey(out, "cab", need + 1, de) == need && !out[need] && out[need + 1] == 0x3c);
    CHECK(p == process && t == thread);
    BAD(nkey(dest, "a", SIZE_MAX, c) == INT32_MAX);
    BAD(wkey(odd, L"abc", huge, c) == INT32_MAX);
    BAD(nkey(NULL, "abc", 2, c) == INT32_MAX);
    BAD(wkey(odd, NULL, 1, c) == INT32_MAX);
    BAD(nc("x", "x", huge, c) == INT32_MAX);
    BAD(wci(odd, odd, huge, c) == INT32_MAX);
    BAD(mc("x", "x", huge, c) == INT32_MAX);
    BAD(nci("A", "a", SIZE_MAX) == INT32_MAX);
    BAD(wcni(odd, odd, huge) == INT32_MAX);
    BAD(mci("z", "z", huge) == INT32_MAX);
    BAD(ic(NULL, pair, ja) == INT32_MAX);
    BAD(!islead(pair, NULL, ja));
    BAD(!istrail(NULL, pair, ja));
    BAD(type(NULL, 1, c) == -1);
    CHECK(!memcmp(odd, L"Abc\0", 10) && !memcmp(w, L"ABCD", 8));
    if (v >= 80) {
        int(__cdecl * config)(int) = GET("_configthreadlocale");
        CHECK(config);
        int before = config(0);
        CHECK(before == 1 || before == 2);
        BAD(config(99) == -1);
        CHECK(config(0) == before);
    }
    release(c);
    release(de);
    release(ja);
    return 0;
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"ucrtbase.dll");
    CHECK(lib);
    err = GET("_errno");
    locale_mode = GET("_configthreadlocale");
    SetInvalid set = GET("_set_invalid_parameter_handler"),
               tls = GET("_set_thread_local_invalid_parameter_handler");
    CHECK(err && locale_mode && set && tls);
    char *mapping = VirtualAlloc(NULL, 65536, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(mapping);
    DWORD prior = 0;
    char *edge = mapping + 16384;
    CHECK(VirtualProtect(edge, 4096, PAGE_NOACCESS, &prior));
    Invalid before = set(global), prev = tls(local);
    CHECK(!run(LoadLibraryW(L"crtdll.dll"), 20, edge));
    CHECK(!run(LoadLibraryW(L"msvcrt.dll"), 0, edge));
    CHECK(!run(LoadLibraryW(L"msvcr80.dll"), 80, edge));
    CHECK(!run(LoadLibraryW(L"msvcr90.dll"), 90, edge));
    CHECK(!run(LoadLibraryW(L"msvcr100.dll"), 100, edge));
    CHECK(!run(LoadLibraryW(L"msvcr110.dll"), 110, edge));
    CHECK(!run(LoadLibraryW(L"msvcr120.dll"), 120, edge));
    CHECK(!run(lib, 140, edge));
    CHECK(tls(prev) == local && set(before) == global);
    CHECK(VirtualFree(mapping, 0, MEM_RELEASE));
    puts("legacy_collate ok");
    puts("PASS legacy_collate");
    return 0;
}
