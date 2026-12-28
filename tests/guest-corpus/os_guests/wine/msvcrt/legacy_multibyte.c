// Exercise the Win64 pre-UCRT and UCRT secure conversion paths with finite,
// unterminated input ending immediately before a protected guest page.
#undef _WIN32_WINNT
#include "check.h"
typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *SetInvalid)(Invalid);
typedef int(__cdecl *Char)(int *, char *, size_t, wchar_t);
static volatile unsigned process, thread, bad;
static int *(__cdecl *err)(void);
static void __cdecl local(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++thread;
}
static void __cdecl global(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++process;
}
extern int dirty_char(Char, int *, char *);
__asm__(".text\n.globl dirty_char\ndirty_char:\n"
        "movq %rcx,%rax\nmovq %rdx,%rcx\nmovq %r8,%rdx\nmovq $1,%r8\n"
        "movabsq $0xdeadbeefbadb0041,%r9\njmpq *%rax\n");

#define GET(n) ((void *)GetProcAddress(lib, n))
#define BAD(expr, code)                   \
    do {                                  \
        unsigned x = process, y = thread; \
        *err() = 0;                       \
        CHECK((expr));                    \
        CHECK(*err() == (code));          \
        CHECK(process == x + (v < 140));  \
        CHECK(thread == y + (v == 140));  \
        CHECK(!bad);                      \
    } while (0)
static size_t length(const void *slot) {
    size_t n;
    memcpy(&n, slot, sizeof n);
    return n;
}
static int run(HMODULE lib, unsigned v, char *edge) {
    CHECK(lib);
    void *(__cdecl * create)(int, const char *) = GET("_create_locale");
    void(__cdecl * release)(void *) = GET("_free_locale");
    int(__cdecl * decode)(size_t *, wchar_t *, size_t, const char *, size_t, void *) = GET("_mbstowcs_s_l");
    int(__cdecl * encode)(size_t *, char *, size_t, const wchar_t *, size_t, void *) = GET("_wcstombs_s_l");
    int(__cdecl * mbs)(size_t *, wchar_t *, size_t, const char *, size_t) = GET("mbstowcs_s");
    int(__cdecl * wcs)(size_t *, char *, size_t, const wchar_t *, size_t) = GET("wcstombs_s");
    int(__cdecl * wchar)(int *, char *, size_t, wchar_t, void *) = GET("_wctomb_s_l");
    Char single = GET("wctomb_s");
    int(__cdecl * restart)(size_t *, char *, size_t, wchar_t, void *) = GET("wcrtomb_s");
    size_t(__cdecl * mr)(wchar_t *, const char **, size_t, void *) = GET("mbsrtowcs");
    size_t(__cdecl * wr)(char *, const wchar_t **, size_t, void *) = GET("wcsrtombs");
    int(__cdecl * mrs)(size_t *, wchar_t *, size_t, const char **, size_t, void *) = GET("mbsrtowcs_s");
    int(__cdecl * wrs)(size_t *, char *, size_t, const wchar_t **, size_t, void *) = GET("wcsrtombs_s");
    CHECK(create && release && decode && encode && mbs && wcs && wchar && single && restart && mr && wr &&
          mrs && wrs);
    void *c = create(2, "C"), *utf = create(2, ".UTF8"), *ja = create(2, "ja-JP");
    CHECK(c && utf && ja);
    unsigned x = process, y = thread;
    unsigned char slot[10], dst[22], state[10];
    char bytes[12];
    memset(slot, 0xcd, 10);
    memset(dst, 0xef, 22);
    memset(state, 0xbb, 10);
    size_t *ret = (void *)(slot + 1);
    wchar_t *wide = (void *)(dst + 1);
    char *out = bytes + 1;
    memset(bytes, 0x5a, sizeof bytes);
    CHECK(!dirty_char(single, (int *)(void *)ret, out) && out[0] == 'A' && out[1] == 'Z');
    CHECK(!restart(ret, out, 10, 'B', state + 1) && length(ret) == 1 && out[0] == 'B');
    if (v < 140)
        CHECK(!memcmp(state + 1, "\0\0\0\0", 4) && state[0] == 0xbb && state[5] == 0xbb);
    CHECK(!wchar((int *)(void *)ret, out, 2, 0x3042, ja));
    CHECK(!memcmp(out, "\x82\xa0", 2));
    memcpy(edge - 2, "\x82\xa0", 2);
    CHECK(!decode(ret, wide, 10, edge - 2, 1, ja) && length(ret) == 2);
    CHECK(!memcmp(wide, L"\x3042", 4));
    memcpy(edge - 2, L"\x3042", 2);
    CHECK(!encode(ret, out, 10, (void *)(edge - 2), 2, ja) && length(ret) == 3);
    CHECK(!memcmp(out, "\x82\xa0", 3));
    memcpy(edge - 4, "\xf0\x9f\x9a\x80", 4);
    CHECK(!decode(ret, wide, 10, edge - 4, 2, utf) && length(ret) == 3);
    CHECK(!memcmp(wide, L"\xd83d\xde80", 6));
    memcpy(edge - 4, wide, 4);
    CHECK(!encode(ret, out, 10, (void *)(edge - 4), 4, utf) && length(ret) == 5);
    CHECK(!memcmp(out, "\xf0\x9f\x9a\x80", 5));
    memcpy(edge - 4, "Abcd", 4);
    CHECK(!mbs(ret, wide, 10, edge - 4, 4) && length(ret) == 5 && !memcmp(wide, L"Abcd", 10));
    memcpy(edge - 8, wide, 8);
    CHECK(!wcs(ret, out, 10, (void *)(edge - 8), 4) && length(ret) == 5 && !strcmp(out, "Abcd"));
    CHECK(!decode(ret, NULL, 0, "01234", 1, c) && length(ret) == 6);
    CHECK(encode(ret, out, 1, L"AB", SIZE_MAX, c) == 80 && length(ret) == 1 && !out[0]);
    CHECK(encode(ret, NULL, 0, L"\xfffd", 1, c) == (v == 140 ? 42 : 0) &&
          length(ret) == (v == 140 ? 0u : 2u));
    CHECK(encode(ret, out, 4, L"\xfffd", 1, c) == 42 && !out[0] && !length(ret));
    CHECK(!decode(ret, wide, 10, "a\xff", 1, utf) && length(ret) == 2 && !memcmp(wide, L"a", 4));
    CHECK(decode(ret, wide, 10, "a\xff", 2, utf) == 42 && !length(ret) && !dst[1] && !dst[2]);
    CHECK(!encode(ret, out, 10, L"Q\xfffd", 1, c) && length(ret) == 2 && !strcmp(out, "Q"));
    const char *pos = "AB", *start = pos;
    const wchar_t *wpos = L"AB";
    CHECK(!mrs(ret, NULL, 0, &pos, 6, NULL) && length(ret) == 3 && pos == start);
    CHECK(!mrs(ret, wide, 1, &pos, 6, NULL) && length(ret) == 2 && pos == start + 1);
    CHECK(!dst[1] && !dst[2]);
    CHECK(mr(wide, &pos, 3, NULL) == 1 && !pos && !memcmp(wide, L"B", 4));
    CHECK(!wrs(ret, out, 10, &wpos, 6, NULL) && length(ret) == 3 && !wpos && !strcmp(out, "AB"));
    CHECK(x == process && y == thread);
    BAD(wchar(NULL, out, 1, 0x3042, ja) == 34, 34);
    BAD(single(NULL, out, 0, 'A') == 34, 34);
    BAD(restart(ret, out, 0, 'A', state + 1) == 34, 34);
    CHECK(length(ret) == SIZE_MAX);
    BAD(decode(ret, NULL, 1, "z", 1, c) == 22, 22);
    BAD(encode(ret, out, 1, L"z", 1, c) == 34, 34);
    BAD(mbs(ret, wide, 1, "z", 1) == 34, 34);
    BAD(wcs(ret, out, 10, NULL, 1) == 22, 22);
    BAD(mr(wide, NULL, 1, NULL) == SIZE_MAX, 22);
    BAD(wr(out, NULL, 1, NULL) == SIZE_MAX, 22);
    BAD(mrs(ret, wide, 0, NULL, 1, NULL) == 22, 22);
    BAD(wrs(ret, NULL, 1, NULL, 1, NULL) == 22, 22);
    if (v == 140) {
        CHECK(!mbs(ret, wide, 2, NULL, 0) && length(ret) == 1);
        CHECK(!wcs(ret, out, 2, NULL, 0) && length(ret) == 1);
        BAD(mbs(ret, wide, INT32_MAX + 1ull, "z", SIZE_MAX) == 22, 22);
    } else {
        BAD(mbs(ret, wide, 2, NULL, 0) == 22, 22);
        BAD(wcs(ret, out, 2, NULL, 0) == 22, 22);
    }
    CHECK(bytes[0] == 'Z' && bytes[11] == 'Z' && dst[0] == 0xef && dst[21] == 0xef && slot[0] == 0xcd &&
          slot[9] == 0xcd);
    release(c);
    release(utf);
    release(ja);
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"ucrtbase.dll");
    CHECK(lib);
    err = GET("_errno");
    SetInvalid set = GET("_set_invalid_parameter_handler"),
               tls = GET("_set_thread_local_invalid_parameter_handler");
    CHECK(err && set && tls);
    char *mapping = VirtualAlloc(NULL, 65536, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(mapping);
    DWORD prior = 0;
    char *edge = mapping + 16384;
    CHECK(VirtualProtect(edge, 4096, PAGE_NOACCESS, &prior));
    Invalid before = set(global), prev = tls(local);
    CHECK(!run(LoadLibraryW(L"msvcrt.dll"), 0, edge));
    CHECK(!run(LoadLibraryW(L"msvcr80.dll"), 80, edge));
    CHECK(!run(LoadLibraryW(L"msvcr90.dll"), 90, edge));
    CHECK(!run(LoadLibraryW(L"msvcr100.dll"), 100, edge));
    CHECK(!run(LoadLibraryW(L"msvcr110.dll"), 110, edge));
    CHECK(!run(LoadLibraryW(L"msvcr120.dll"), 120, edge));
    CHECK(!run(lib, 140, edge));
    CHECK(tls(prev) == local && set(before) == global);
    CHECK(VirtualFree(mapping, 0, MEM_RELEASE));
    puts("legacy_multibyte ok");
    puts("PASS legacy_multibyte");
    return 0;
}
