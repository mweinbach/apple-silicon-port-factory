// Standalone Windows x64 guest for GDI+ font lifetimes and mixed FP slots.
#undef _WIN32_WINNT
#include "check.h"
#define ATTACH(result, name, slot, ...)                                     \
    result(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(slot)))

int main(void) {
    HMODULE lib = LoadLibraryW(L"gdiplus.dll");
    CHECK(lib);
    ATTACH(int, GdiplusStartup, 609, ULONG_PTR *, const void *, void *);
    ATTACH(void, GdiplusShutdown, 608, ULONG_PTR);
    ATTACH(int, GdipNewInstalledFontCollection, 432, void **);
    ATTACH(int, GdipNewPrivateFontCollection, 433, void **);
    ATTACH(int, GdipDeletePrivateFontCollection, 140, void **);
    ATTACH(int, GdipGetFontCollectionFamilyCount, 253, void *, int *);
    ATTACH(int, GdipGetFontCollectionFamilyList, 254, void *, int, void **, int *);
    ATTACH(int, GdipGetGenericFontFamilySansSerif, 261, void **);
    ATTACH(int, GdipCreateFontFamilyFromName, 79, LPCWSTR, void *, void **);
    ATTACH(int, GdipGetFamilyName, 252, void *, WCHAR *, LANGID);
    ATTACH(int, GdipIsStyleAvailable, 407, void *, int, BOOL *);
    ATTACH(int, GdipGetEmHeight, 248, void *, int, USHORT *);
    ATTACH(int, GdipGetCellAscent, 232, void *, int, USHORT *);
    ATTACH(int, GdipGetCellDescent, 233, void *, int, USHORT *);
    ATTACH(int, GdipGetLineSpacing, 295, void *, int, USHORT *);
    ATTACH(int, GdipCreateFont, 78, void *, float, int, UINT, void **);
    ATTACH(int, GdipGetFontSize, 257, void *, float *);
    ATTACH(int, GdipGetFontStyle, 258, void *, int *);
    ATTACH(int, GdipGetFontUnit, 259, void *, UINT *);
    ATTACH(int, GdipGetFontHeightGivenDPI, 256, void *, float, float *);
    ATTACH(int, GdipCloneFont, 48, void *, void **);
    ATTACH(int, GdipGetFamily, 251, void *, void **);
    ATTACH(int, GdipDeleteFont, 133, void *);
    ATTACH(int, GdipDeleteFontFamily, 134, void *);

    ULONG_PTR token = 0;
    ULONGLONG startup[3] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL) && token);

    void *installed = NULL, *private_fonts = NULL, *family = NULL, *named = NULL;
    CHECK(!GdipNewInstalledFontCollection(&installed) && installed);
    int count = 0, found = -1;
    CHECK(!GdipGetFontCollectionFamilyCount(installed, &count) && count > 0);
    CHECK(!GdipNewPrivateFontCollection(&private_fonts) && private_fonts);
    void *empty = installed;
    CHECK(!GdipGetFontCollectionFamilyList(private_fonts, 1, &empty, &found) && !found && !empty);
    CHECK(!GdipGetGenericFontFamilySansSerif(&family) && family);
    WCHAR name[32] = {0};
    CHECK(!GdipGetFamilyName(family, name, 0) && name[0]);
    CHECK(GdipCreateFontFamilyFromName(name, private_fonts, &named) == 14);
    CHECK(!GdipDeletePrivateFontCollection(&private_fonts));
    CHECK(!GdipCreateFontFamilyFromName(name, installed, &named) && named == family);
    CHECK(!GdipDeleteFontFamily(named));

    BOOL available = FALSE;
    USHORT asc, desc, em, line;
    BYTE raw_em[4] = {0x75, 0, 0, 0x75};
    CHECK(!GdipIsStyleAvailable(family, 0, &available) && available);
    CHECK(!GdipGetEmHeight(family, 0, (USHORT *)(raw_em + 1)));
    memcpy(&em, raw_em + 1, sizeof(em));
    CHECK(em && raw_em[0] == 0x75 && raw_em[3] == 0x75);
    CHECK(!GdipGetCellAscent(family, 0, &asc) && asc);
    CHECK(!GdipGetCellDescent(family, 0, &desc) && desc);
    CHECK(!GdipGetLineSpacing(family, 0, &line) && line);

    void *font = NULL, *copy = NULL, *from_font = NULL;
    CHECK(GdipCreateFont(family, -12.5f, 4, 3, &font) == 2);
    // Size and DPI are in xmm1. The font output is in the fifth (stack) slot.
    CHECK(!GdipCreateFont(family, 12.5f, 4, 3, &font) && font);
    CHECK(!GdipCloneFont(font, &copy) && copy && copy != font);
    CHECK(!GdipDeleteFont(font));
    float size = -1.0f, height = -1.0f;
    int style = -1;
    UINT unit = 0;
    CHECK(!GdipGetFontSize(copy, &size) && size == 12.5f);
    CHECK(!GdipGetFontStyle(copy, &style) && style == 4);
    CHECK(!GdipGetFontUnit(copy, &unit) && unit == 3);
    CHECK(!GdipGetFontHeightGivenDPI(copy, 144.0f, &height));
    float difference = height - 25.0f * line / em;
    CHECK(difference > -0.001f && difference < 0.001f);
    CHECK(!GdipGetFamily(copy, &from_font) && from_font == family);
    CHECK(!GdipDeleteFontFamily(from_font));
    CHECK(!GdipDeleteFontFamily(family));
    CHECK(!GdipDeleteFont(copy));
    GdiplusShutdown(token);
    CHECK(FreeLibrary(lib));
    puts("gdiplus_fonts OK");
    puts("PASS gdiplus_fonts");
    return 0;
}
