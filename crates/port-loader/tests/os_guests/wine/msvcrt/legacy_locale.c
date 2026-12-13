#undef _WIN32_WINNT
#include "check.h"

/* Win64 pre-UCRT locale_t, field order from Wine 12.0-rc2 include/msvcrt/corecrt.h
 * and dlls/msvcrt/msvcrt.h. Copyright 2000 Francois Gouget, 2001 Jon Griffiths,
 * 2004 Dimitrie O. Paun. LGPL-2.1-or-later. */
#include <stddef.h>
typedef unsigned char U8;
typedef struct {
    uint16_t language, country, cp;
} Id;
typedef struct {
    const char *text;
    const wchar_t *wide;
    int *refs, *wrefs;
} Category;
typedef struct {
    int32_t refs;
    uint32_t cp, collate_cp, handles[6];
    Id ids[6];
    Category categories[6];
    int32_t clike, max_char_size;
    int *intl_refs, *num_refs, *mon_refs;
    const char **lconv;
    int *ctype_refs;
    uint16_t *ctype1;
    const uint16_t *pctype;
    const U8 *lower, *upper;
    const U8 *time;
} LegacyInfo;
typedef struct {
    int32_t refs, cp, dbcs, lcid;
    uint16_t ranges[6];
    U8 flags[257];
    U8 cases[256];
} LegacyMb;
typedef struct {
    LegacyInfo *loc;
    LegacyMb *mb;
} Pair;
_Static_assert(sizeof(Pair) == 16 && sizeof(LegacyInfo) == 352, "Win64 locale");
_Static_assert(offsetof(LegacyInfo, pctype) == 320 && offsetof(LegacyInfo, time) == 344, "Win64 locinfo");
_Static_assert(offsetof(LegacyMb, cases) == 285 && sizeof(LegacyMb) == 544, "Win64 mbcinfo");

#define PROC(dll, id, ret, name, ...)                                  \
    ret(__cdecl *id)(__VA_ARGS__) = (void *)GetProcAddress(dll, name); \
    CHECK(id)
static const void *load_pointer(const U8 *p) {
    const void *result;
    memcpy(&result, p, sizeof(result));
    return result;
}
static int load32(const U8 *p) {
    int n;
    memcpy(&n, p, sizeof(n));
    return n;
}

static int check_profile(const wchar_t *name, int version) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll);
    PROC(dll, create, Pair *, "_create_locale", int, const char *);
    PROC(dll, current, Pair *, "_get_current_locale", void);
    PROC(dll, destroy, void, "_free_locale", Pair *);
    PROC(dll, current_cp, int, "_getmbcp", void);
    PROC(dll, set_cp, int, "_setmbcp", int);
    PROC(dll, select_locale, char *, "setlocale", int, const char *);
    PROC(dll, have_kana, int, "_ismbbkana_l", unsigned, void *);
    CHECK(!create(6, "C") && !create(2, NULL));
    Pair *jp = create(2, "Japanese_Japan.932");
    CHECK(jp && jp->loc && jp->mb);
    LegacyInfo *loc = jp->loc;
    CHECK(loc->cp == 932 && loc->collate_cp == 0 && loc->max_char_size == 2);
    CHECK(loc->handles[2] == 0x411 && loc->ids[2].cp == 932);
    CHECK(loc->refs == 1 && *loc->categories[2].refs == 1);
    CHECK(!strcmp(loc->categories[1].text, "C"));
    CHECK(loc->pctype == loc->ctype1 + 1 && !loc->pctype[-1]);
    CHECK((loc->pctype[0x82] & 0x8000) != 0);
    CHECK(loc->lower['A'] == 'a' && loc->upper['b'] == 'B');
    CHECK(loc->lconv && !strcmp(*loc->lconv, "."));
    CHECK(loc->time && !strcmp(load_pointer(loc->time), "Sun"));
    CHECK(load_pointer(loc->time) == loc->time + (version == 80 || version == 90 ? 356 : 704));
    CHECK(load32(loc->time + (version >= 110 ? 344 : 348)) == 1);
    CHECK(jp->mb->refs == 1 && jp->mb->cp == 932 && jp->mb->dbcs == 1 && jp->mb->lcid == 0x411);
    CHECK((jp->mb->flags[0x83] & 4) && jp->mb->cases['A'] == 'a');
    CHECK(jp->mb->ranges[0] == 0x8260 && jp->mb->ranges[1] == 0x8279 && jp->mb->ranges[2] == 0x21);
    U8 packed[18] = {0};
    memcpy(packed + 1, jp, sizeof(Pair));
    CHECK(have_kana(0xa6, packed + 1) && !packed[0] && !packed[17]);
    destroy(jp);
    if (version >= 80) {
        PROC(dll, alias, Pair *, "__create_locale", int, const char *);
        PROC(dll, drop_alias, void, "__free_locale", Pair *);
        Pair *de = alias(4, "German_Germany.1252");
        CHECK(de && !strcmp(*de->loc->lconv, ",") && de->loc->cp == 0);
        drop_alias(de);
    }
    if (version >= 110) {
        PROC(dll, create_wide, Pair *, "_wcreate_locale", int, const wchar_t *);
        Pair *ja = create_wide(2, L"Japanese_Japan.932");
        CHECK(ja && !wcscmp(load_pointer((const U8 *)ja->loc + 352 + 2 * 8), L"ja-JP"));
        destroy(ja);
    }
    int saved_cp = current_cp();
    CHECK(set_cp(1252) == 0);
    Pair *a = current(), *b = current();
    CHECK(a && b && a != b && a->loc == b->loc && a->mb == b->mb && a->mb->cp == 1252);
    int refs = b->loc->refs;
    CHECK(refs >= 2 && b->mb->refs >= 2);
    destroy(a);
    CHECK(b->loc->refs + 1 == refs);
    CHECK(set_cp(932) == 0 && b->mb->cp == 1252 && b->mb->refs == 1);
    Pair *c = current();
    CHECK(c && c->loc == b->loc && c->mb != b->mb && c->mb->cp == 932);
    destroy(c);
    destroy(b);
    char saved_locale[1024];
    const char *original = select_locale(0, NULL);
    CHECK(original && strlen(original) < sizeof(saved_locale));
    memcpy(saved_locale, original, strlen(original) + 1);
    CHECK(select_locale(0, "English_United States.1252"));
    Pair *first = current();
    CHECK(first && first->loc && first->loc->time && first->loc->clike);
    size_t ref_offset = version >= 110 ? 348 : 352;
    for (int cat = 1; cat <= 5; ++cat) {
        CHECK(select_locale(cat, "C"));
        Pair *next = current();
        CHECK(next && next->loc && next->loc != first->loc);
        CHECK(first->loc->refs == 1 && next->loc->refs == 3);
        for (int i = 1; i <= 5; ++i) {
            Category *prev = &first->loc->categories[i];
            Category *cur = &next->loc->categories[i];
            CHECK(cur->refs && *cur->refs == (i <= cat ? 3 : 4));
            CHECK((cur->refs == prev->refs) == (i > cat));
            CHECK((cur->text == prev->text) == (i > cat));
        }
        CHECK((next->loc->time == first->loc->time) == (cat < 5));
        CHECK(load32(first->loc->time + ref_offset) == (cat < 5 ? 4 : 1));
        CHECK(load32(next->loc->time + ref_offset) == (cat < 5 ? 4 : 2));
        destroy(next);
    }
    destroy(first);
    CHECK(select_locale(0, saved_locale));
    CHECK(set_cp(saved_cp) == 0);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(check_profile(L"msvcrt.dll", 0) == 0);
    CHECK(check_profile(L"msvcr80.dll", 80) == 0);
    CHECK(check_profile(L"msvcr90.dll", 90) == 0);
    CHECK(check_profile(L"msvcr100.dll", 100) == 0);
    CHECK(check_profile(L"msvcr110.dll", 110) == 0);
    CHECK(check_profile(L"msvcr120.dll", 120) == 0);
    puts("PASS legacy_locale");
    return 0;
}
