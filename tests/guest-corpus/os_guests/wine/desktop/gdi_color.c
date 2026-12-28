#undef _WIN32_WINNT
#include "check.h"
#define RESOLVE(name)                                                             \
    __typeof__(&name) use_##name = (__typeof__(&name))GetProcAddress(gdi, #name); \
    CHECK(use_##name != NULL)

struct profile_test {
    HDC dc;
    __typeof__(&GetColorSpace) current;
    HCOLORSPACE expected;
    const WCHAR *wide;
    const char *ansi;
    unsigned calls;
};

static int CALLBACK report_w(LPWSTR name, LPARAM arg) {
    struct profile_test *state = (struct profile_test *)arg;
    if (!name || state->current(state->dc) != state->expected)
        return 0;
    for (unsigned i = 0; i < MAX_PATH; ++i) {
        if (state->wide[i] != name[i])
            return 0;
        if (!name[i]) {
            state->calls++;
            return 37;
        }
    }
    return 0;
}

static int CALLBACK report_a(LPSTR name, LPARAM arg) {
    struct profile_test *state = (struct profile_test *)arg;
    if (!name || state->current(state->dc) != state->expected)
        return 0;
    for (unsigned i = 0; i < MAX_PATH; ++i) {
        if (state->ansi[i] != name[i])
            return 0;
        if (!name[i]) {
            state->calls++;
            return -3;
        }
    }
    return 0;
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    RESOLVE(CreateCompatibleDC);
    RESOLVE(CreateCompatibleBitmap);
    RESOLVE(SelectObject);
    RESOLVE(DeleteObject);
    RESOLVE(DeleteDC);
    RESOLVE(SaveDC);
    RESOLVE(RestoreDC);
    RESOLVE(SetPixel);
    RESOLVE(GetPixel);
    RESOLVE(GetObjectType);
    RESOLVE(CreateColorSpaceW);
    RESOLVE(GetLogColorSpaceA);
    RESOLVE(SetColorSpace);
    RESOLVE(GetColorSpace);
    RESOLVE(DeleteColorSpace);
    RESOLVE(GetICMProfileA);
    RESOLVE(GetICMProfileW);
    RESOLVE(SetICMProfileW);
    RESOLVE(EnumICMProfilesA);
    RESOLVE(EnumICMProfilesW);
    RESOLVE(SetICMMode);
    RESOLVE(CheckColorsInGamut);
    RESOLVE(ColorMatchToTarget);

    HDC dc = use_CreateCompatibleDC(NULL), target = use_CreateCompatibleDC(NULL);
    CHECK(dc && target);
    HBITMAP bm = use_CreateCompatibleBitmap(dc, 2, 1);
    HGDIOBJ old = use_SelectObject(dc, bm);
    CHECK(old && old != HGDI_ERROR);
    HCOLORSPACE stock = use_GetColorSpace(dc);
    CHECK(stock && use_GetObjectType(stock) == OBJ_COLORSPACE);

    WCHAR wide[MAX_PATH];
    char ansi[MAX_PATH];
    DWORD size = 0;
    CHECK(!use_GetICMProfileW(dc, &size, NULL));
    CHECK(size > 1 && size < MAX_PATH);
    DWORD count = size;
    wide[0] = 0xbeef;
    size--;
    CHECK(!use_GetICMProfileW(dc, &size, wide));
    CHECK(wide[0] == 0xbeef && size == count);
    CHECK(use_GetICMProfileW(dc, &size, wide));
    CHECK(wide[size - 1] == 0 && use_SetICMProfileW(dc, wide));
    size = MAX_PATH;
    CHECK(use_GetICMProfileA(dc, &size, ansi) && size > 1 && ansi[size - 1] == 0);
    struct profile_test state = {dc, use_GetColorSpace, stock, wide, ansi, 0};
    CHECK(use_EnumICMProfilesA(dc, report_a, (LPARAM)&state) == -3);
    CHECK(use_EnumICMProfilesW(dc, report_w, (LPARAM)&state) == 37);
    CHECK(state.calls == 2);

    LOGCOLORSPACEW space = {0};
    space.lcsSignature = 0x50534f43;
    space.lcsVersion = 0x400;
    space.lcsSize = sizeof(space);
    space.lcsIntent = LCS_GM_IMAGES;
    space.lcsCSType = LCS_CALIBRATED_RGB;
    CHECK(!use_CreateColorSpaceW(&space));
    space.lcsEndpoints.ciexyzRed.ciexyzX = 0x60000000;
    space.lcsEndpoints.ciexyzGreen.ciexyzY = 0x40000000;
    space.lcsEndpoints.ciexyzBlue.ciexyzZ = 0x40000000;
    space.lcsGammaRed = space.lcsGammaBlue = space.lcsGammaGreen = 65536;
    HCOLORSPACE cs = use_CreateColorSpaceW(&space);
    CHECK(cs != NULL);
    LOGCOLORSPACEA back;
    CHECK(!use_GetLogColorSpaceA(cs, &back, sizeof(back) - 1));
    CHECK(use_GetLogColorSpaceA(cs, &back, sizeof(back)));
    CHECK(back.lcsGammaBlue == 65536 && back.lcsSize == sizeof(back));
    CHECK(use_SetColorSpace(dc, cs) == stock);
    CHECK(use_SaveDC(dc) == 1);
    CHECK(use_SetColorSpace(dc, stock) == cs);
    CHECK(!use_DeleteColorSpace(cs));
    CHECK(use_RestoreDC(dc, -1) && use_GetColorSpace(dc) == cs);
    BYTE triples[6] = {0, 0, 0, 0, 0, 255}, flags[2] = {2, 2};
    CHECK(use_CheckColorsInGamut(dc, triples, flags, 2));
    CHECK(flags[0] == 0 && flags[1] == 255);
    CHECK(!use_ColorMatchToTarget(dc, target, CS_ENABLE));
    CHECK(use_SetICMMode(dc, ICM_ON) && use_SetICMMode(target, ICM_ON));
    CHECK(use_SetICMMode(dc, ICM_QUERY) == ICM_ON);
    COLORREF mapped = use_SetPixel(dc, 0, 0, RGB(64, 0, 0));
    CHECK(GetRValue(mapped) == 255 && GetGValue(mapped) == 0);
    CHECK(GetBValue(mapped) >= 43 && GetBValue(mapped) <= 49);
    CHECK(use_GetPixel(dc, 0, 0) == mapped);
    CHECK(use_ColorMatchToTarget(dc, target, CS_ENABLE));
    CHECK(!use_ColorMatchToTarget(target, dc, CS_ENABLE));
    CHECK(use_SetColorSpace(dc, stock) == cs);
    CHECK(use_SetPixel(dc, 0, 0, RGB(64, 0, 0)) == mapped);
    CHECK(use_ColorMatchToTarget(dc, target, CS_DISABLE));
    CHECK(use_SetPixel(dc, 1, 0, RGB(64, 0, 0)) == RGB(64, 0, 0));
    CHECK(use_ColorMatchToTarget(dc, target, CS_DELETE_TRANSFORM));
    CHECK(use_DeleteColorSpace(cs));
    CHECK(use_SelectObject(dc, old) == bm && use_DeleteObject(bm));
    CHECK(use_DeleteDC(dc) && use_DeleteDC(target));
    puts("gdi LOGCOLORSPACE, gamut, proofing, profile callbacks and saved ownership passed");
    puts("PASS gdi_color");
    return 0;
}
