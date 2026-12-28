#undef _WIN32_WINNT
#include "check.h"
#include <usp10.h>

#define BIND(dll, api)                                                             \
    __typeof__(&api) p##api = (__typeof__(&api))(void *)GetProcAddress(dll, #api); \
    CHECK(p##api != NULL)
#define GDI(api) BIND(gdi, api)
#define USP(api) BIND(usp, api)
#define TAG(a, b, c, d) ((DWORD)(a) | ((DWORD)(b) << 8) | ((DWORD)(c) << 16) | ((DWORD)(d) << 24))

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll"), usp = LoadLibraryA("usp10.dll");
    CHECK(gdi && usp);
    GDI(CreateCompatibleDC);
    GDI(DeleteDC);
    GDI(CreateFontIndirectW);
    GDI(SelectObject);
    GDI(DeleteObject);
    GDI(GetGlyphIndicesW);
    GDI(GetCharWidthI);
    GDI(GetCharWidth32W);
    GDI(SetBkMode);
    GDI(BeginPath);
    GDI(EndPath);
    GDI(GetPath);
    GDI(AbortPath);
    USP(ScriptItemizeOpenType);
    USP(ScriptGetCMap);
    USP(ScriptShape);
    USP(ScriptPlace);
    USP(ScriptShapeOpenType);
    USP(ScriptPlaceOpenType);
    USP(ScriptTextOut);
    USP(ScriptFreeCache);

    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc);
    LOGFONTW lf = {.lfHeight = -48, .lfFaceName = L"Hiragino Sans"};
    HFONT font = pCreateFontIndirectW(&lf);
    CHECK(font);
    HGDIOBJ old = pSelectObject(dc, font);
    CHECK(old && old != HGDI_ERROR);
    SCRIPT_CACHE cache = NULL;
    SCRIPT_ITEM items[4] = {0};
    OPENTYPE_TAG tags[4] = {0};
    int runs = -1;
    CHECK(pScriptItemizeOpenType(L"AVA", 3, 4, NULL, NULL, items, tags, &runs) == S_OK);
    CHECK(runs == 1 && tags[0] == TAG('l', 'a', 't', 'n') && items[1].iCharPos == 3);
    SCRIPT_ANALYSIS sa = items[0].a;
    const DWORD latn = tags[0], dflt = TAG('d', 'f', 'l', 't');
    WORD physical[3] = {0}, ids[6] = {0}, clusters[6] = {0};
    CHECK(pGetGlyphIndicesW(dc, L"AVA", 3, physical, 0) == 3 && physical[0] && physical[1]);
    CHECK(pScriptGetCMap(NULL, &cache, L"AVA", 3, 0, ids) == E_PENDING && !cache);
    CHECK(pScriptGetCMap(dc, &cache, L"AVA", 3, 0, ids) == S_OK && cache);
    CHECK(memcmp(ids, physical, sizeof(physical)) == 0);
    SCRIPT_VISATTR vis[6] = {0};
    int count = 0;
    CHECK(pScriptShape(NULL, &cache, L"AVA", 3, 6, &sa, ids, clusters, vis, &count) == S_OK);
    CHECK(count == 3 && !sa.fNoGlyphIndex && memcmp(ids, physical, sizeof(physical)) == 0);
    CHECK(clusters[0] == 0 && clusters[1] == 1 && clusters[2] == 2);
    int widths[3] = {0}, advances[6] = {0};
    GOFFSET offsets[6] = {0};
    ABC abc = {0};
    CHECK(pGetCharWidthI(dc, 0, 3, physical, widths));
    CHECK(pScriptPlace(dc, &cache, ids, count, vis, &sa, advances, offsets, &abc) == S_OK);
    CHECK(memcmp(widths, advances, sizeof(widths)) == 0);
    CHECK((int)abc.abcB + abc.abcA + abc.abcC == widths[0] + widths[1] + widths[2]);
    int a_width = 0;
    CHECK(pGetCharWidth32W(dc, 'A', 'A', &a_width) && a_width == widths[0]);
    CHECK(pSetBkMode(dc, TRANSPARENT) != 0);
    CHECK(pBeginPath(dc));
    CHECK(pScriptTextOut(dc, &cache, 7, 60, 0, NULL, &sa, NULL, 0, ids, count, advances, NULL, offsets) ==
          S_OK);
    CHECK(pEndPath(dc));
    CHECK(pGetPath(dc, NULL, NULL, 0) > 6);
    CHECK(pAbortPath(dc));

    OPENTYPE_FEATURE_RECORD record = {TAG('k', 'e', 'r', 'n'), 1};
    TEXTRANGE_PROPERTIES enabled = {&record, 1}, *ranges[2] = {&enabled, NULL};
    int lengths[2] = {3, 0};
    SCRIPT_CHARPROP chars[6] = {0};
    SCRIPT_GLYPHPROP props[6] = {0};
    CHECK(pScriptShapeOpenType(dc, &cache, &sa, latn, dflt, lengths, ranges, 1, L"AVA", 3, 6, clusters, chars,
                               ids, props, &count) == S_OK &&
          count == 3);
    CHECK(pScriptPlaceOpenType(dc, &cache, &sa, latn, dflt, lengths, ranges, 1, L"AVA", clusters, chars, 3,
                               ids, props, count, advances, offsets, &abc) == S_OK);
    CHECK(advances[0] < widths[0] && advances[1] < widths[1] && advances[2] == widths[2]);
    CHECK((int)abc.abcB + abc.abcA + abc.abcC == advances[0] + advances[1] + advances[2]);
    record.lParameter = 0;
    CHECK(pScriptPlaceOpenType(NULL, &cache, &sa, latn, dflt, lengths, ranges, 1, L"AVA", clusters, chars, 3,
                               ids, props, count, advances, offsets, &abc) == S_OK);
    CHECK(memcmp(widths, advances, sizeof(widths)) == 0);

    record = (OPENTYPE_FEATURE_RECORD){TAG('l', 'i', 'g', 'a'), 1};
    lengths[0] = 3;
    lengths[1] = 2;
    count = -1;
    CHECK(pScriptShapeOpenType(dc, &cache, &sa, latn, dflt, lengths, ranges, 2, L"ffifi", 5, 3, clusters,
                               chars, ids, props, &count) == S_OK);
    CHECK(count == 3 && ids[0] && ids[1] && ids[2]);
    CHECK(clusters[0] == 0 && clusters[1] == 0 && clusters[2] == 0 && clusters[3] == 1 && clusters[4] == 2);
    CHECK(pScriptPlaceOpenType(dc, &cache, &sa, latn, dflt, lengths, ranges, 2, L"ffifi", clusters, chars, 5,
                               ids, props, count, advances, offsets, &abc) == S_OK);
    CHECK(advances[0] > advances[1] && advances[2] > 0);
    lengths[1] = 1;
    count = 42;
    ids[0] = 0xcafe;
    CHECK(pScriptShapeOpenType(dc, &cache, &sa, latn, dflt, lengths, ranges, 2, L"ffifi", 5, 3, clusters,
                               chars, ids, props, &count) == E_INVALIDARG);
    CHECK(count == 42 && ids[0] == 0xcafe);
    CHECK(pScriptFreeCache(&cache) == S_OK && !cache);
    CHECK(pSelectObject(dc, old) == font && pDeleteObject(font) && pDeleteDC(dc));
    CHECK(FreeLibrary(usp) && FreeLibrary(gdi));
    puts("PASS gdi_script");
    return 0;
}
