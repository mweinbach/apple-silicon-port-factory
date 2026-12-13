#undef _WIN32_WINNT
#include "check.h"

typedef unsigned char U8;
#define PROC(dll, id, ret, name, ...)                                  \
    ret(__cdecl *id)(__VA_ARGS__) = (void *)GetProcAddress(dll, name); \
    CHECK(id)

static int check_modern(const wchar_t *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll);
    PROC(dll, create, void *, "_create_locale", int, const char *);
    PROC(dll, destroy, void, "_free_locale", void *);
    PROC(dll, kana, int, "_ismbbkalnum_l", unsigned, void *);
    PROC(dll, inc, U8 *, "_mbsninc_l", const U8 *, size_t, void *);
    PROC(dll, find, U8 *, "_mbsstr_l", const U8 *, const U8 *, void *);
    PROC(dll, len, size_t, "_mbstrnlen_l", const char *, size_t, void *);
    PROC(dll, set, int, "_mbsnset_s_l", U8 *, size_t, unsigned, size_t, void *);
    PROC(dll, setb, int, "_mbsnbset_s_l", U8 *, size_t, unsigned, size_t, void *);
    PROC(dll, append, int, "_mbsncat_s_l", U8 *, size_t, const U8 *, size_t, void *);
    void *ja = create(0, "ja-JP");
    CHECK(ja);
    const U8 text[] = {0x95, 0x5c, 0x5c, 0};
    CHECK(kana(0xa6, ja) && !kana(0xa1, ja));
    CHECK(find(text, (const U8 *)"\\", ja) == text + 2);
    CHECK(inc(text, 1, ja) == text + 2);
    CHECK(len((const char *)text, sizeof(text), ja) == 2);
    CHECK(len("\x81\x20", 3, ja) == (size_t)-1);
    U8 data[] = "!abcde\0?";
    CHECK(set(data + 1, 6, 0x82a0, 2, ja) == 0);
    CHECK(!memcmp(data,
                  "!\x82\xa0\x82\xa0"
                  "e\0?",
                  sizeof(data)));
    CHECK(setb(data + 1, 6, 0x82a2, 3, ja) == 0);
    CHECK(!memcmp(data,
                  "!\x82\xa2 \xa0"
                  "e\0?",
                  sizeof(data)));
    data[1] = 0;
    CHECK(append(data + 1, 4, text, 1, ja) == 0);
    CHECK(append(data + 1, 4, text, (size_t)-1, ja) == 80);
    CHECK(!memcmp(data, "!\x95\\\0", 4) && data[7] == '?');
    destroy(ja);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(check_modern(L"ucrtbase.dll") == 0);
    CHECK(check_modern(L"msvcr120.dll") == 0);
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    CHECK(u);
    PROC(u, getcp, int, "_getmbcp", void);
    PROC(u, setcp, int, "_setmbcp", int);
    PROC(u, getmap, U8 *, "__p__mbcasemap", void);
    int saved = getcp();
    const U8 *map = (const U8 *)(void *)GetProcAddress(u, "_mbcasemap");
    CHECK(map && map == getmap());
    CHECK(setcp(1252) == 0 && map['A'] == 'a' && map[0xc0] == 0xe0);
    CHECK(setcp(932) == 0 && map == getmap() && map[0xe0] == 0);
    CHECK(setcp(saved) == 0 && FreeLibrary(u));
    const wchar_t *legacy[] = {L"msvcrt.dll", L"crtdll.dll"};
    for (int i = 0; i < 2; ++i) {
        HMODULE dll = LoadLibraryW(legacy[i]);
        CHECK(dll);
        PROC(dll, graph, int, "_ismbbgraph", unsigned);
        PROC(dll, copy, U8 *, "_mbscpy", U8 *, const U8 *);
        PROC(dll, cat, U8 *, "_mbscat", U8 *, const U8 *);
        U8 tmp[4];
        CHECK(graph('!') && !graph(' '));
        CHECK(copy(tmp, (const U8 *)"x") == tmp);
        CHECK(cat(tmp, (const U8 *)"y") == tmp && !memcmp(tmp, "xy", 3));
        CHECK(FreeLibrary(dll));
    }
    puts("PASS crt_mbcs");
    return 0;
}
