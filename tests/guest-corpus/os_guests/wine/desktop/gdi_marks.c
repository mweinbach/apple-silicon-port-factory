#undef _WIN32_WINNT
#include "check.h"
#include <usp10.h>

#define BIND(dll, api)                                                             \
    __typeof__(&api) p##api = (__typeof__(&api))(void *)GetProcAddress(dll, #api); \
    CHECK(p##api != NULL)
#define TAG(a, b, c, d) ((DWORD)(a) | ((DWORD)(b) << 8) | ((DWORD)(c) << 16) | ((DWORD)(d) << 24))

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll"), usp = LoadLibraryA("usp10.dll");
    CHECK(gdi && usp);
    BIND(gdi, CreateCompatibleDC);
    BIND(gdi, DeleteDC);
    BIND(gdi, CreateFontIndirectW);
    BIND(gdi, SelectObject);
    BIND(gdi, DeleteObject);
    BIND(gdi, GetGlyphIndicesW);
    BIND(gdi, GetCharABCWidthsI);
    BIND(usp, ScriptItemizeOpenType);
    BIND(usp, ScriptShapeOpenType);
    BIND(usp, ScriptPlaceOpenType);
    BIND(usp, ScriptApplyLogicalWidth);
    BIND(usp, ScriptFreeCache);

    HDC dc = pCreateCompatibleDC(NULL);
    LOGFONTW lf = {.lfHeight = -48, .lfFaceName = L"Arial"};
    HFONT font = pCreateFontIndirectW(&lf);
    CHECK(dc && font);
    HGDIOBJ old = pSelectObject(dc, font);
    CHECK(old && old != HGDI_ERROR);

    SCRIPT_ITEM items[3] = {0};
    OPENTYPE_TAG tags[3] = {0};
    int runs = -1;
    CHECK(pScriptItemizeOpenType(L"A", 1, 3, NULL, NULL, items, tags, &runs) == S_OK);
    CHECK(runs == 1 && tags[0] == TAG('l', 'a', 't', 'n'));
    const WCHAR text[] = {0x41, 0x301};
    const DWORD dflt = TAG('d', 'f', 'l', 't');
    WORD physical[2] = {0}, glyphs[2] = {0}, clusters[2] = {0xffff, 0xffff};
    CHECK(pGetGlyphIndicesW(dc, text, 2, physical, 0) == 2 && physical[0] && physical[1]);
    ABC ink[2] = {0};
    CHECK(pGetCharABCWidthsI(dc, 0, 2, physical, ink));
    CHECK(ink[0].abcA < 0 || ink[0].abcC < 0);
    SCRIPT_CACHE cache = NULL;
    SCRIPT_ANALYSIS sa = items[0].a;
    OPENTYPE_FEATURE_RECORD record = {TAG('m', 'a', 'r', 'k'), 1};
    TEXTRANGE_PROPERTIES enabled = {&record, 1}, *range = &enabled;
    int length = 2, count = -1;
    SCRIPT_CHARPROP chars[2] = {0};
    SCRIPT_GLYPHPROP props[2] = {0};
    CHECK(pScriptShapeOpenType(dc, &cache, &sa, tags[0], dflt, &length, &range, 1, text, 2, 2, clusters,
                               chars, glyphs, props, &count) == S_OK);
    CHECK(count == 2 && clusters[0] == 0 && clusters[1] == 0);
    CHECK(props[1].sva.fDiacritic && props[1].sva.fZeroWidth);
    CHECK(!memcmp(physical, glyphs, sizeof(physical)));
    GOFFSET offsets[2] = {0};
    int widths[2] = {-1, -1};
    ABC abc = {0};
    CHECK(pScriptPlaceOpenType(dc, &cache, &sa, tags[0], dflt, &length, &range, 1, text, clusters, chars, 2,
                               glyphs, props, count, widths, offsets, &abc) == S_OK);
    CHECK(widths[0] > 0 && widths[1] == 0 && offsets[1].du < 0);
    CHECK(abc.abcA == ink[0].abcA && abc.abcC == ink[0].abcC);
    CHECK(abc.abcA + (int)abc.abcB + abc.abcC == widths[0]);
    int dx[2] = {40, 0};
    SCRIPT_VISATTR vis[2] = {props[0].sva, props[1].sva};
    CHECK(pScriptApplyLogicalWidth(dx, 2, 2, clusters, vis, widths, &sa, &abc, widths) == S_OK);
    CHECK(widths[0] == 40 && widths[1] == 0 && abc.abcA + (int)abc.abcB + abc.abcC == 40);
    CHECK(abc.abcA == ink[0].abcA && abc.abcC == ink[0].abcC);
    record.lParameter = 0;
    CHECK(pScriptPlaceOpenType(NULL, &cache, &sa, tags[0], dflt, &length, &range, 1, text, clusters, chars, 2,
                               glyphs, props, count, widths, offsets, &abc) == S_OK);
    CHECK(offsets[1].du == 0 && offsets[1].dv == 0 && widths[1] == 0);

    record.lParameter = 1;
    clusters[1] = 2;
    widths[0] = 1234;
    CHECK(pScriptPlaceOpenType(dc, &cache, &sa, tags[0], dflt, &length, &range, 1, text, clusters, chars, 2,
                               glyphs, props, count, widths, offsets, &abc) == E_INVALIDARG);
    CHECK(widths[0] == 1234);
    CHECK(pScriptFreeCache(&cache) == S_OK && !cache);
    CHECK(pSelectObject(dc, old) == font && pDeleteObject(font) && pDeleteDC(dc));
    CHECK(FreeLibrary(usp) && FreeLibrary(gdi));
    puts("PASS gdi_marks");
    return 0;
}
