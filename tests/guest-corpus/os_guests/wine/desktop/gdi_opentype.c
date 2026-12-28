#undef _WIN32_WINNT
#include "check.h"

#define GDI(api)                                                                   \
    __typeof__(&api) p##api = (__typeof__(&api))(void *)GetProcAddress(gdi, #api); \
    CHECK(p##api != NULL)
#define SCRIPT(api, type, dll)                             \
    type p##api = (type)(void *)GetProcAddress(dll, #api); \
    CHECK(p##api != NULL)
#define TAG(a, b, c, d) ((DWORD)(a) | ((DWORD)(b) << 8) | ((DWORD)(c) << 16) | ((DWORD)(d) << 24))

typedef HRESULT(WINAPI *QueryScript)(HDC, void **, void *, int, DWORD *, int *);
typedef HRESULT(WINAPI *QueryLang)(HDC, void **, void *, DWORD, int, DWORD *, int *);
typedef HRESULT(WINAPI *QueryFeature)(HDC, void **, void *, DWORD, DWORD, int, DWORD *, int *);
typedef HRESULT(WINAPI *QueryAlternate)(HDC, void **, void *, DWORD, DWORD, DWORD, WORD, int, WORD *, int *);
typedef HRESULT(WINAPI *Substitute)(HDC, void **, void *, DWORD, DWORD, DWORD, LONG, WORD, WORD *);
typedef HRESULT(WINAPI *ReleaseCache)(void **);

static int has(DWORD *tags, int n, DWORD value) {
    for (int i = 0; i < n; ++i)
        if (tags[i] == value)
            return 1;
    return 0;
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll"), usp = LoadLibraryA("usp10.dll");
    CHECK(gdi && usp);
    GDI(CreateCompatibleDC);
    GDI(DeleteDC);
    GDI(CreateFontIndirectW);
    GDI(SelectObject);
    GDI(DeleteObject);
    GDI(GetGlyphIndicesW);
    GDI(GetFontData);
    SCRIPT(ScriptGetFontScriptTags, QueryScript, gdi);
    SCRIPT(ScriptGetFontLanguageTags, QueryLang, usp);
    SCRIPT(ScriptGetFontFeatureTags, QueryFeature, usp);
    SCRIPT(ScriptGetFontAlternateGlyphs, QueryAlternate, gdi);
    SCRIPT(ScriptSubstituteSingleGlyph, Substitute, usp);
    SCRIPT(ScriptFreeCache, ReleaseCache, usp);

    const DWORD script = TAG('l', 'a', 't', 'n'), lang = TAG('d', 'f', 'l', 't'),
                feature = TAG('z', 'e', 'r', 'o');
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc);
    LOGFONTW lf = {.lfHeight = -20, .lfFaceName = L"Hiragino Sans"};
    HFONT font = pCreateFontIndirectW(&lf);
    CHECK(font);
    HGDIOBJ old = pSelectObject(dc, font);
    CHECK(old && old != HGDI_ERROR);
    DWORD nbytes = pGetFontData(dc, TAG('G', 'S', 'U', 'B'), 0, NULL, 0);
    CHECK(nbytes != GDI_ERROR && nbytes > 10);

    void *cache = NULL;
    DWORD tags[512];
    int n = -1;
    CHECK(pScriptGetFontScriptTags(dc, &cache, NULL, 0, tags, &n) == E_INVALIDARG && !cache && n == -1);
    CHECK(pScriptGetFontScriptTags(NULL, &cache, NULL, 512, tags, &n) == E_PENDING && !cache);
    CHECK(pScriptGetFontScriptTags(dc, &cache, NULL, 512, tags, &n) == S_OK && cache);
    CHECK(n > 0 && n <= 512 && has(tags, n, script));
    CHECK(pScriptGetFontLanguageTags(NULL, &cache, NULL, script, 512, tags, &n) == S_OK);
    CHECK(n > 0 && n <= 512 && has(tags, n, lang));
    CHECK(pScriptGetFontFeatureTags(NULL, &cache, NULL, script, lang, 512, tags, &n) == S_OK);
    CHECK(n > 0 && n <= 512 && has(tags, n, feature));

    WORD glyph = 0, changed = 0;
    CHECK(pGetGlyphIndicesW(dc, L"0", 1, &glyph, 0) == 1 && glyph);
    unsigned char storage[18];
    memset(storage, 0xab, sizeof(storage));
    WORD *list = (WORD *)(void *)(storage + 1);
    CHECK(pScriptGetFontAlternateGlyphs(NULL, &cache, NULL, script, lang, feature, glyph, 1, list, &n) ==
          E_OUTOFMEMORY);
    CHECK(n == 0 && storage[3] == 0xab);
    CHECK(pScriptGetFontAlternateGlyphs(NULL, &cache, NULL, script, lang, feature, glyph, 8, list, &n) ==
          S_OK);
    CHECK(n == 2 && list[0] == glyph && list[1] != glyph && storage[0] == 0xab && storage[5] == 0xab);
    CHECK(pScriptSubstituteSingleGlyph(NULL, &cache, NULL, script, lang, feature, 1, glyph, &changed) ==
          S_OK);
    CHECK(changed == list[1]);
    CHECK(pScriptSubstituteSingleGlyph(NULL, &cache, NULL, script, lang, feature, 2, glyph, &changed) ==
          E_INVALIDARG);
    CHECK(changed == list[1]);
    CHECK(pSelectObject(dc, old) == font && pDeleteObject(font) && pDeleteDC(dc));
    CHECK(pScriptGetFontAlternateGlyphs(NULL, &cache, NULL, script, lang, feature, glyph, 8, list, &n) ==
          S_OK);
    CHECK(n == 2 && list[1] == changed);
    CHECK(pScriptFreeCache(&cache) == S_OK && !cache);
    CHECK(FreeLibrary(usp) && FreeLibrary(gdi));
    puts("PASS gdi_opentype");
    return 0;
}
