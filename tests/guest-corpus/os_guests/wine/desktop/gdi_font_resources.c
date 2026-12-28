#undef _WIN32_WINNT
#include "check.h"

struct Realization {
    DWORD size, flags, cache, instance, count;
    WORD face, simulations;
};
struct FileInfo {
    FILETIME time;
    LARGE_INTEGER length;
    WCHAR path[512];
};
typedef BOOL(WINAPI *Realize)(HDC, struct Realization *);
typedef BOOL(WINAPI *FileDetails)(DWORD, DWORD, struct FileInfo *, SIZE_T, SIZE_T *);
typedef BOOL(WINAPI *FileRead)(DWORD, DWORD, UINT64, void *, SIZE_T);
#define PIN(type, name)                                      \
    type p##name = (type)(void *)GetProcAddress(gdi, #name); \
    CHECK(p##name != NULL)
#define BIND(api) PIN(__typeof__(&api), api)

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi);
    BIND(CreateCompatibleDC);
    BIND(DeleteDC);
    BIND(DeleteObject);
    BIND(SelectObject);
    BIND(CreateFontIndirectExW);
    BIND(AddFontMemResourceEx);
    BIND(RemoveFontMemResourceEx);
    BIND(GetOutlineTextMetricsW);
    BIND(GetCharacterPlacementW);
    BIND(GetFontData);
    PIN(Realize, GetFontRealizationInfo);
    PIN(FileDetails, GetFontFileInfo);
    PIN(FileRead, GetFontFileData);
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc);
    struct Realization r = {.size = sizeof(r)};
    CHECK(pGetFontRealizationInfo(dc, &r));
    CHECK(r.count == 1 && r.cache && r.instance && (r.flags & 3) == 3);
    SIZE_T required = 0;
    CHECK(!pGetFontFileInfo(r.instance, 0, NULL, 0, &required));
    CHECK(required >= 18 && required <= sizeof(struct FileInfo));
    struct FileInfo info;
    CHECK(pGetFontFileInfo(r.instance, 0, &info, required, &required));
    CHECK(info.length.QuadPart >= 16 && info.length.QuadPart <= 128 * 1024 * 1024);
    DWORD length = info.length.LowPart;
    HANDLE heap = GetProcessHeap();
    BYTE *image = (BYTE *)HeapAlloc(heap, 0, length);
    CHECK(image);
    CHECK(!pGetFontFileData(r.instance, 0, (UINT64)length - 1, image, 2));
    CHECK(pGetFontFileData(r.instance, 0, 0, image, length));
    BYTE first[16];
    memcpy(first, image, sizeof(first));

    DWORD count = 0;
    CHECK(!pAddFontMemResourceEx(image, 8, NULL, &count));
    HANDLE token = pAddFontMemResourceEx(image, length, NULL, &count);
    CHECK(token && count);
    memset(image, 0, 16);
    CHECK(HeapFree(heap, 0, image));
    UINT n = pGetOutlineTextMetricsW(dc, 0, NULL);
    CHECK(n > sizeof(OUTLINETEXTMETRICW) && n < 4096);
    OUTLINETEXTMETRICW *metrics = (OUTLINETEXTMETRICW *)HeapAlloc(heap, 0, n);
    CHECK(metrics && pGetOutlineTextMetricsW(dc, n, metrics) == n);
    uintptr_t off = (uintptr_t)metrics->otmpFamilyName;
    CHECK(off >= sizeof(*metrics) && off + 2 <= n);
    ENUMLOGFONTEXDVW desc = {0};
    desc.elfEnumLogfontEx.elfLogFont.lfHeight = -18;
    WCHAR *source = (WCHAR *)((BYTE *)metrics + off);
    for (size_t i = 0; i < LF_FACESIZE - 1 && off + 2 * i + 2 <= n && source[i]; ++i)
        desc.elfEnumLogfontEx.elfLogFont.lfFaceName[i] = source[i];
    CHECK(HeapFree(heap, 0, metrics));
    HFONT font = pCreateFontIndirectExW(&desc);
    CHECK(font);
    HGDIOBJ old = pSelectObject(dc, font);
    CHECK(old && old != HGDI_ERROR);
    CHECK(pRemoveFontMemResourceEx(token));
    CHECK(!pRemoveFontMemResourceEx(token));
    CHECK(pGetFontRealizationInfo(dc, &r) && r.count == 1);
    CHECK(pGetFontFileInfo(r.instance, 0, &info, sizeof(info), &required));
    CHECK(!info.path[0] && info.length.QuadPart == length);
    BYTE sample[16];
    CHECK(pGetFontFileData(r.instance, 0, 0, sample, sizeof(sample)));
    CHECK(!memcmp(first, sample, sizeof(first)));
    CHECK(pGetFontData(dc, 0x64616568, 12, sample, 4) == 4);
    CHECK(!memcmp(sample, "\x5f\x0f\x3c\xf5", 4));

    WCHAR output[4], glyphs[4];
    UINT order[4];
    int advances[4], caret[4];
    GCP_RESULTSW placement = {
        .lStructSize = sizeof(placement),
        .lpOutString = output,
        .lpOrder = order,
        .lpDx = advances,
        .lpCaretPos = caret,
        .lpGlyphs = glyphs,
        .nGlyphs = 4,
    };
    DWORD extent = pGetCharacterPlacementW(dc,
                                           L"A\x05d0\x05d1"
                                           L"B",
                                           4, 0, &placement, GCP_REORDER);
    CHECK(extent && placement.nGlyphs == 4 && placement.nMaxFit == 4);
    CHECK(output[0] == 'A' && output[1] == 0x5d1 && output[2] == 0x5d0 && output[3] == 'B');
    CHECK(order[0] == 0 && order[1] == 2 && order[2] == 1 && order[3] == 3);
    CHECK(glyphs[0] && glyphs[3] && !caret[0] && caret[1] > caret[2]);
    CHECK(advances[0] + advances[1] + advances[2] + advances[3] == LOWORD(extent));
    CHECK(pSelectObject(dc, old) == font);
    CHECK(pDeleteObject(font));
    CHECK(!pGetFontFileData(r.instance, 0, 0, sample, 1));
    CHECK(pDeleteDC(dc));
    CHECK(FreeLibrary(gdi));
    puts("PASS gdi_font_resources");
    return 0;
}
