
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <math.h>

typedef struct { uint16_t script; uint32_t shapes; } DW_SCRIPT_ANALYSIS;
typedef struct { uint16_t bits; } DW_SHAPING_TEXT_PROPS;
typedef struct { uint16_t bits; } DW_SHAPING_GLYPH_PROPS;
typedef struct { float advanceOffset; float ascenderOffset; } DW_GLYPH_OFFSET;
typedef struct { float m11, m12, m21, m22, dx, dy; } DW_MATRIX;

typedef HRESULT (WINAPI *PFN_DWriteCreateFactory)(UINT32, const GUID*, void**);

typedef struct { void **vtbl; } ComIface;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d)\n", (msg), __LINE__); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

int main(void) {
    HMODULE dw = LoadLibraryA("dwrite.dll");
    CHECK(dw != NULL, "LoadLibraryA(dwrite.dll)");
    PFN_DWriteCreateFactory pCreate =
        (PFN_DWriteCreateFactory)GetProcAddress(dw, "DWriteCreateFactory");
    CHECK(pCreate != NULL, "GetProcAddress(DWriteCreateFactory)");

    // IID_IDWriteFactory = {b859ee5a-d838-4b5b-a2e8-1adc7d93db48}
    static const GUID IID_IDWriteFactory = {
        0xb859ee5a, 0xd838, 0x4b5b, {0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48}
    };
    ComIface *fac = NULL;
    CHECK(pCreate(0, &IID_IDWriteFactory, (void**)&fac) == S_OK && fac != NULL, "DWriteCreateFactory");

    // GetSystemFontCollection (slot 3) -> FindFamilyName(L"Segoe UI") (slot 5) -> GetFontFamily (slot 4)
    // -> GetFirstMatchingFont (slot 7) -> CreateFontFace (slot 13)
    typedef HRESULT (WINAPI *PFN_GetSysCol)(void*, void**, BOOL);
    typedef HRESULT (WINAPI *PFN_FindFam)(void*, const WCHAR*, UINT32*, BOOL*);
    typedef HRESULT (WINAPI *PFN_GetFam)(void*, UINT32, void**);
    typedef HRESULT (WINAPI *PFN_GetMatch)(void*, UINT32, UINT32, UINT32, void**);
    typedef HRESULT (WINAPI *PFN_CreateFace)(void*, void**);
    typedef HRESULT (WINAPI *PFN_CreateTA)(void*, void**);
    typedef ULONG (WINAPI *PFN_Release)(void*);

    ComIface *col = NULL, *fam = NULL, *font = NULL, *face = NULL, *ta = NULL;
    CHECK(((PFN_GetSysCol)fac->vtbl[3])(fac, (void**)&col, FALSE) == S_OK && col != NULL, "GetSystemFontCollection");
    UINT32 fam_idx = 0;
    BOOL fam_exists = FALSE;
    CHECK(((PFN_FindFam)col->vtbl[5])(col, L"Segoe UI", &fam_idx, &fam_exists) == S_OK && fam_exists, "FindFamilyName(Segoe UI)");
    CHECK(((PFN_GetFam)col->vtbl[4])(col, fam_idx, (void**)&fam) == S_OK && fam != NULL, "GetFontFamily");
    CHECK(((PFN_GetMatch)fam->vtbl[7])(fam, 400, 5, 0, (void**)&font) == S_OK && font != NULL, "GetFirstMatchingFont");
    CHECK(((PFN_CreateFace)font->vtbl[13])(font, (void**)&face) == S_OK && face != NULL, "CreateFontFace");
    CHECK(((PFN_CreateTA)fac->vtbl[21])(fac, (void**)&ta) == S_OK && ta != NULL, "CreateTextAnalyzer");

    // Slot 7: GetGlyphs (18 parameters)
    typedef HRESULT (WINAPI *PFN_GetGlyphs)(
        void*, const WCHAR*, UINT32, void*, BOOL, BOOL,
        const DW_SCRIPT_ANALYSIS*, const WCHAR*, void*, const void**,
        const UINT32*, UINT32, UINT32, UINT16*, DW_SHAPING_TEXT_PROPS*,
        UINT16*, DW_SHAPING_GLYPH_PROPS*, UINT32*
    );
    const WCHAR text[] = L"Hi!";
    UINT16 cmap[3] = { 99, 99, 99 };
    DW_SHAPING_TEXT_PROPS tprops[3] = { {0}, {0}, {0} };
    UINT16 gids[3] = { 0, 0, 0 };
    DW_SHAPING_GLYPH_PROPS gprops[3] = { {0}, {0}, {0} };
    UINT32 actual = 0;
    HRESULT hr = ((PFN_GetGlyphs)ta->vtbl[7])(
        ta, text, 3, face, FALSE, FALSE,
        NULL, NULL, NULL, NULL, NULL, 0,
        3, cmap, tprops, gids, gprops, &actual
    );
    CHECK(hr == S_OK, "GetGlyphs hr");
    CHECK(actual == 3, "GetGlyphs actualGlyphCount == 3");
    CHECK(cmap[0] == 0 && cmap[1] == 1 && cmap[2] == 2, "GetGlyphs clusterMap");
    CHECK(gids[0] != 0 && gids[1] != 0 && gids[2] != 0, "GetGlyphs glyphIndices");
    CHECK(gprops[0].bits != 0 && gprops[1].bits != 0, "GetGlyphs glyphProps");

    // Slot 8: GetGlyphPlacements (19 parameters)
    typedef HRESULT (WINAPI *PFN_GetGlyphPlacements)(
        void*, const WCHAR*, const UINT16*, const DW_SHAPING_TEXT_PROPS*, UINT32,
        const UINT16*, const DW_SHAPING_GLYPH_PROPS*, UINT32,
        void*, float, BOOL, BOOL,
        const DW_SCRIPT_ANALYSIS*, const WCHAR*, const void**, const UINT32*, UINT32,
        float*, DW_GLYPH_OFFSET*
    );
    float adv[3] = { -1.0f, -1.0f, -1.0f };
    DW_GLYPH_OFFSET offs[3] = { {9.0f, 9.0f}, {9.0f, 9.0f}, {9.0f, 9.0f} };
    hr = ((PFN_GetGlyphPlacements)ta->vtbl[8])(
        ta, text, cmap, tprops, 3,
        gids, gprops, 3,
        face, 16.0f, FALSE, FALSE,
        NULL, NULL, NULL, NULL, 0,
        adv, offs
    );
    CHECK(hr == S_OK, "GetGlyphPlacements hr");
    CHECK(adv[0] > 0.0f && adv[1] > 0.0f && adv[2] > 0.0f, "GetGlyphPlacements advances > 0");
    CHECK(offs[0].advanceOffset == 0.0f && offs[2].ascenderOffset == 0.0f, "GetGlyphPlacements offsets zeroed");

    // Slot 9: GetGdiCompatibleGlyphPlacements (22 parameters)
    typedef HRESULT (WINAPI *PFN_GetGdiPlacements)(
        void*, const WCHAR*, const UINT16*, const DW_SHAPING_TEXT_PROPS*, UINT32,
        const UINT16*, const DW_SHAPING_GLYPH_PROPS*, UINT32,
        void*, float, float, const DW_MATRIX*, BOOL, BOOL, BOOL,
        const DW_SCRIPT_ANALYSIS*, const WCHAR*, const void**, const UINT32*, UINT32,
        float*, DW_GLYPH_OFFSET*
    );
    float gdi_adv[3] = { -1.0f, -1.0f, -1.0f };
    offs[0].advanceOffset = 7.0f;
    hr = ((PFN_GetGdiPlacements)ta->vtbl[9])(
        ta, text, cmap, tprops, 3,
        gids, gprops, 3,
        face, 16.0f, 1.0f, NULL, FALSE, FALSE, FALSE,
        NULL, NULL, NULL, NULL, 0,
        gdi_adv, offs
    );
    CHECK(hr == S_OK, "GetGdiCompatibleGlyphPlacements hr");
    CHECK(gdi_adv[0] > 0.0f && fabsf(gdi_adv[0] - roundf(gdi_adv[0])) < 1e-4f, "GDI snapped advance");
    CHECK(offs[0].advanceOffset == 0.0f, "GetGdiCompatibleGlyphPlacements offsets zeroed");

    ((PFN_Release)ta->vtbl[2])(ta);
    ((PFN_Release)face->vtbl[2])(face);
    ((PFN_Release)font->vtbl[2])(font);
    ((PFN_Release)fam->vtbl[2])(fam);
    ((PFN_Release)col->vtbl[2])(col);
    ((PFN_Release)fac->vtbl[2])(fac);

    printf("CORPUS_DWRITE_TA: PASS ALL\n");
    fflush(stdout);
    return 0;
}
