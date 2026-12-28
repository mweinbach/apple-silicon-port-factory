#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(api)                                                                  \
    __typeof__(&api) p##api = (__typeof__(&api))(void *)GetProcAddress(gdi, #api); \
    CHECK(p##api != NULL)

struct EnumProbe {
    HDC dc;
    __typeof__(&GetCurrentObject) current;
    int accepted;
    int calls;
};

static int CALLBACK visit(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM parameter) {
    struct EnumProbe *probe = (struct EnumProbe *)parameter;
    ++probe->calls;
    probe->accepted = type && lf && lf->lfFaceName[0] && tm && tm->tmHeight > 0 &&
                      lf->lfCharSet == tm->tmCharSet && probe->current(probe->dc, OBJ_FONT);
    return 0;
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    BIND(CreateCompatibleDC);
    BIND(DeleteDC);
    BIND(GetCurrentObject);
    BIND(TranslateCharsetInfo);
    BIND(GetRasterizerCaps);
    BIND(GetTextCharsetInfo);
    BIND(GetTextCharset);
    BIND(GetFontData);
    BIND(GetFontUnicodeRanges);
    BIND(GetOutlineTextMetricsW);
    BIND(GetGlyphIndicesW);
    BIND(GetCharWidthI);
    BIND(GetCharABCWidthsA);
    BIND(GetCharABCWidthsW);
    BIND(GetCharABCWidthsI);
    BIND(GetGlyphOutlineW);
    BIND(GetKerningPairsW);
    BIND(GetFontLanguageInfo);
    BIND(GetTextExtentPoint32W);
    BIND(SetTextJustification);
    BIND(SetTextAlign);
    BIND(PolyTextOutW);
    BIND(GetCurrentPositionEx);
    BIND(EnumFontsW);

    HDC dc = pCreateCompatibleDC(0);
    CHECK(dc != NULL);
    CHARSETINFO cs;
    CHECK(pTranslateCharsetInfo((DWORD *)(uintptr_t)932, &cs, TCI_SRCCODEPAGE));
    CHECK(cs.ciCharset == SHIFTJIS_CHARSET && cs.ciACP == 932 && cs.fs.fsCsb[0] == (1u << 17));
    CHECK(!pTranslateCharsetInfo((DWORD *)(uintptr_t)DEFAULT_CHARSET, &cs, TCI_SRCCHARSET));
    RASTERIZER_STATUS rs;
    CHECK(!pGetRasterizerCaps(&rs, sizeof(rs) - 1));
    CHECK(pGetRasterizerCaps(&rs, sizeof(rs)) && rs.nSize == sizeof(rs) && (rs.wFlags & TT_ENABLED));
    FONTSIGNATURE sig;
    CHECK(pGetTextCharsetInfo(dc, &sig, 0) == pGetTextCharset(dc));

    unsigned char head[6] = {0xcd, 0, 0, 0, 0, 0xcd};
    CHECK(pGetFontData(dc, 0x64616568, 12, head + 1, 4) == 4);
    CHECK(!memcmp(head, "\xcd\x5f\x0f\x3c\xf5\xcd", 6));
    CHECK(pGetFontData(dc, 0x7a7a7a7a, 0, NULL, 0) == GDI_ERROR);
    DWORD size = pGetFontUnicodeRanges(dc, NULL);
    static unsigned char buffer[131088];
    CHECK(size >= sizeof(GLYPHSET) && size <= sizeof(buffer));
    GLYPHSET *set = (GLYPHSET *)(void *)buffer;
    CHECK(pGetFontUnicodeRanges(dc, set) == size && set->cbThis == size);
    CHECK(size == offsetof(GLYPHSET, ranges) + set->cRanges * sizeof(WCRANGE));
    CHECK(set->cGlyphsSupported > 0);
    size = pGetOutlineTextMetricsW(dc, 0, NULL);
    OUTLINETEXTMETRICW *metrics = (OUTLINETEXTMETRICW *)(void *)buffer;
    CHECK(size > sizeof(*metrics) && size <= sizeof(buffer));
    CHECK(pGetOutlineTextMetricsW(dc, size, metrics) == size && metrics->otmSize == size);
    CHECK(metrics->otmEMSquare > 0 && metrics->otmTextMetrics.tmHeight > 0);
    uintptr_t family = (uintptr_t)metrics->otmpFamilyName;
    CHECK(family >= sizeof(*metrics) && family < size - 1 && buffer[family] != 0);

    WORD glyphs[2];
    ABC abc[2], other[2];
    int widths[2];
    CHECK(pGetGlyphIndicesW(dc, L"AB", 2, glyphs, 0) == 2);
    CHECK(glyphs[0] && glyphs[1] && glyphs[0] != glyphs[1]);
    CHECK(pGetCharABCWidthsW(dc, 'A', 'B', abc) && abc[0].abcB);
    CHECK(!pGetCharABCWidthsW(dc, 'B', 'A', other));
    CHECK(pGetCharABCWidthsA(dc, 'A', 'B', other) && !memcmp(abc, other, sizeof(abc)));
    CHECK(pGetCharABCWidthsI(dc, 0, 2, glyphs, other) && !memcmp(abc, other, sizeof(abc)));
    CHECK(pGetCharWidthI(dc, 0, 2, glyphs, widths));
    CHECK(widths[0] == abc[0].abcA + (int)abc[0].abcB + abc[0].abcC);
    MAT2 identity = {.eM11.value = 1, .eM22.value = 1};
    GLYPHMETRICS gm;
    size = pGetGlyphOutlineW(dc, 'B', GGO_GRAY8_BITMAP, &gm, 0, NULL, &identity);
    CHECK(size && size <= sizeof(buffer) && size == gm.gmBlackBoxY * ((gm.gmBlackBoxX + 3) & ~3u));
    CHECK(pGetGlyphOutlineW(dc, 'B', GGO_GRAY8_BITMAP, &gm, size - 1, buffer, &identity) == GDI_ERROR);
    CHECK(pGetGlyphOutlineW(dc, glyphs[1], GGO_GRAY8_BITMAP | GGO_GLYPH_INDEX, &gm, size, buffer,
                            &identity) == size);
    int ink = 0;
    for (DWORD i = 0; i < size; ++i) {
        CHECK(buffer[i] <= 64);
        ink |= buffer[i];
    }
    CHECK(ink);
    DWORD pairs = pGetKerningPairsW(dc, 0, NULL);
    CHECK(!!pairs == !!(pGetFontLanguageInfo(dc) & GCP_USEKERNING));
    if (pairs) {
        KERNINGPAIR kp;
        CHECK(pGetKerningPairsW(dc, 1, &kp) == 1 && kp.wFirst && kp.wSecond);
    }

    SIZE before, after;
    CHECK(pGetTextExtentPoint32W(dc, L"A  B", 4, &before));
    CHECK(pSetTextJustification(dc, 5, 2));
    CHECK(pGetTextExtentPoint32W(dc, L"A  B", 4, &after));
    CHECK(after.cx == before.cx + 5);
    CHECK(pSetTextAlign(dc, TA_UPDATECP) != GDI_ERROR);
    int advances[] = {2, 3, 4, 5};
    POLYTEXTW runs[] = {{.n = 4, .lpstr = L"A  B"}, {.n = 4, .lpstr = L"A  B", .pdx = advances}};
    CHECK(pPolyTextOutW(dc, runs, 2));
    POINT position;
    CHECK(pGetCurrentPositionEx(dc, &position) && position.x == after.cx + 14);

    struct EnumProbe probe = {.dc = dc, .current = pGetCurrentObject};
    CHECK(pEnumFontsW(dc, NULL, visit, (LPARAM)&probe) == 0);
    CHECK(probe.calls == 1 && probe.accepted);
    CHECK(pDeleteDC(dc));
    CHECK(!pSetTextJustification(dc, 0, 0));
    CHECK(FreeLibrary(gdi));
    puts("PASS gdi_font_extensions");
    return 0;
}
