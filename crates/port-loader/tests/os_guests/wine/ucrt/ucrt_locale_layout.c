#undef _WIN32_WINNT
#include "check.h"

/* Win64 prefix exposed by corecrt.h to _chvalidchk_l and _ischartype_l. */
typedef struct {
    const unsigned short *pctype;
    int maximum;
    unsigned cp;
} LocData;
typedef struct {
    const LocData *info;
    const unsigned char *mb;
} Locale;
typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, dst;
} WinTm;
typedef struct {
    const char *narrow[43];
    int calendar;
    int refs;
    const wchar_t *wide[43];
    const wchar_t *name;
} TimeNames;
_Static_assert(sizeof(Locale) == 16 && sizeof(LocData) == 16, "CRT locale pair");
_Static_assert(sizeof(TimeNames) == 704, "time prefix");

static int verify_times(const wchar_t *dll) {
    HMODULE h = LoadLibraryW(dll);
    CHECK(h);
#define GET(n) (void *)GetProcAddress(h, n)
    char *(__cdecl * choose)(int, const char *) = GET("setlocale");
    void(__cdecl * release)(void *) = GET("free");
    TimeNames *(__cdecl * get[2])(void) = {GET("_Gettnames"), GET("_W_Gettnames")};
    size_t(__cdecl * fmt)(char *, size_t, const char *, const WinTm *, void *) = GET("_Strftime");
    CHECK(choose && release && get[0] && get[1] && fmt);
    for (int k = 0; k < 2; ++k) {
        CHECK(choose(5, "C"));
        TimeNames *n = get[k]();
        CHECK(n && n->calendar == 1 && n->refs == -1);
        CHECK(!strcmp(n->narrow[0], "Sun") && !strcmp(n->narrow[27], "February"));
        const char *cur = (const char *)n + sizeof(*n);
        for (unsigned i = 0; i < 43; ++i) {
            CHECK(cur == n->narrow[i]);
            cur += strlen(cur) + 1;
        }
        for (unsigned i = 0; i < 43; ++i) {
            CHECK(cur == (const char *)n->wide[i]);
            const char *a = n->narrow[i];
            do {
                unsigned short unit;
                memcpy(&unit, cur, 2);
                CHECK(unit == (unsigned char)*a);
                cur += 2;
            } while (*a++);
        }
        CHECK(choose(5, "de-DE"));
        WinTm tm = {20, 13, 22, 14, 10, 123, 2, 317, 0};
        char output[64];
        CHECK(fmt(output, sizeof(output), "%A %B", &tm, n) == 16);
        CHECK(!strcmp(output, "Tuesday November"));
        release(n);
    }
    return 0;
}

int main(void) {
    HMODULE h = LoadLibraryW(L"ucrtbase.dll");
    CHECK(h);
    Locale *(__cdecl * create)(int, const char *) = GET("_create_locale");
    Locale *(__cdecl * create_w)(int, const wchar_t *) = GET("_wcreate_locale");
    void(__cdecl * drop)(void *) = GET("_free_locale");
    Locale *(__cdecl * snapshot)(void) = GET("_get_current_locale");
    int(__cdecl * maximum)(const void *) = GET("___mb_cur_max_l_func");
    int(__cdecl * isalpha_ctx)(int, const void *) = GET("_isalpha_l");
    int(__cdecl * lead)(unsigned, const void *) = GET("_ismbblead_l");
    char *(__cdecl * choose)(int, const char *) = GET("setlocale");
    int(__cdecl * mbcp)(int) = GET("_setmbcp");
    double(__cdecl * numeric)(const char *, char **, const void *) = GET("_strtod_l");
    CHECK(create && create_w && drop && snapshot && maximum && isalpha_ctx && lead && choose && mbcp &&
          numeric);
    CHECK(!create(-1, "C") && !create(0, NULL));
    CHECK(choose(0, "C") && !mbcp(932));
    Locale *c = snapshot();
    Locale *de = create(0, "de-DE");
    Locale *ja = create_w(2, L"ja-JP");
    CHECK(c && c->info && c->mb && de && de->info && ja && ja->info);
    CHECK(c->info->cp == 0 && c->info->maximum == 1 && lead(0x82, c));
    unsigned saved_mbcp;
    memcpy(&saved_mbcp, c->mb + 4, 4);
    CHECK(saved_mbcp == 932 && (c->mb[28 + 0x83] & 4));
    CHECK(de->info->cp == 1252 && de->info->maximum == 1);
    CHECK(de->info->pctype[-1] == 0 && (de->info->pctype[0xe4] & 0x100));
    CHECK(ja->info->cp == 932 && ja->info->maximum == 2 && (ja->info->pctype[0x82] & 0x8000));
    CHECK(choose(0, ".UTF8") && !mbcp(1252));
    CHECK(c->info->cp == 0 && lead(0x82, c) && maximum(ja) == 2);
    Locale *utf = snapshot();
    int(__cdecl * isctype_ctx)(int, int, const void *) = GET("_o__isctype_l");
    int(__cdecl * upper)(int, const void *) = GET("_toupper_l");
    int(__cdecl * lower)(int, const void *) = GET("_tolower_l");
    CHECK(utf && utf->info && utf->info->cp == 65001 && utf->info->maximum == 4);
    CHECK(isctype_ctx && upper && lower);
    for (int v = 128; v <= 255; ++v) {
        int flag = (v >= 0xc2 && v <= 0xf4) ? 0x8000 : 0;
        CHECK(utf->info->pctype[v] == flag && isctype_ctx(v, -1, utf) == flag);
        CHECK(upper(v, utf) == v && lower(v, utf) == v && !lead(v, utf));
    }
    drop(utf);
    unsigned char packed[18] = {0};
    memcpy(packed + 1, de, sizeof(*de));
    CHECK(maximum(packed + 1) == 1 && isalpha_ctx(0xe4, packed + 1));
    char *end = NULL;
    CHECK(numeric("3,5", &end, packed + 1) == 3.5 && end && !*end);
    drop(ja);
    drop(de);
    drop(c);
    drop(NULL);
    CHECK(!verify_times(L"ucrtbase.dll"));
    CHECK(!verify_times(L"msvcr120.dll"));
    CHECK(!verify_times(L"msvcr110.dll"));
    puts("PASS ucrt_locale_layout");
    return 0;
}
