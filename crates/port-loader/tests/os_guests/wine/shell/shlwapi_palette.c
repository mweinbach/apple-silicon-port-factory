// Verify SHLWAPI palette selection, independently owned GDI objects,
// unaligned color readback and stale device-context rejection.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, t, s, ...)                                     \
    t(WINAPI *s)(__VA_ARGS__) = (void *)GetProcAddress(mod, #s); \
    CHECK(s)

int main(void) {
    HMODULE shell = LoadLibraryW(L"shlwapi.dll"), gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(shell && gdi);
    BIND(shell, HPALETTE, SHCreateShellPalette, HDC);
    BIND(shell, HRESULT, SHGetInverseCMAP, BYTE *, ULONG);
    BIND(gdi, UINT, GetNearestPaletteIndex, HPALETTE, COLORREF);
    BIND(gdi, HPALETTE, CreateHalftonePalette, HDC);
    BIND(gdi, HPALETTE, SelectPalette, HDC, HPALETTE, BOOL);
    BIND(gdi, HDC, CreateCompatibleDC, HDC);
    BIND(gdi, BOOL, DeleteDC, HDC);
    BIND(gdi, BOOL, DeleteObject, HGDIOBJ);
    BIND(gdi, DWORD, GetObjectType, HGDIOBJ);
    BIND(gdi, HGDIOBJ, GetStockObject, int);
    BIND(gdi, HGDIOBJ, GetCurrentObject, HDC, UINT);
    BIND(gdi, UINT, GetPaletteEntries, HPALETTE, UINT, UINT, LPPALETTEENTRY);
    BIND(gdi, UINT, SetPaletteEntries, HPALETTE, UINT, UINT, const PALETTEENTRY *);
    BIND(gdi, int, GetDeviceCaps, HDC, int);

    HPALETTE full = SHCreateShellPalette(NULL), reference = CreateHalftonePalette(NULL);
    CHECK(full && reference && full != reference && GetObjectType(full) == OBJ_PAL);
    BYTE raw[2 + 256 * sizeof(PALETTEENTRY)], original[256 * sizeof(PALETTEENTRY)];
    memset(raw, 0x7a, sizeof(raw));
    CHECK(GetPaletteEntries(full, 0, 256, (PALETTEENTRY *)(raw + 1)) == 256);
    CHECK(GetPaletteEntries(reference, 0, 256, (PALETTEENTRY *)original) == 256);
    CHECK(!memcmp(raw + 1, original, sizeof(original)));
    CHECK(raw[0] == 0x7a && raw[sizeof(raw) - 1] == 0x7a);
    static BYTE map[32770];
    BYTE slot[2 + sizeof(BYTE *)] = {0};
    BYTE *table = NULL, *again = NULL;
    memset(map, 0x55, sizeof(map));
    memset(slot, 0x91, sizeof(slot));
    CHECK(SHGetInverseCMAP(NULL, sizeof(table)) == E_POINTER);
    CHECK(SHGetInverseCMAP(map + 1, 4) == E_INVALIDARG);
    CHECK(SHGetInverseCMAP(map + 1, 8192) == E_INVALIDARG);
    CHECK(SHGetInverseCMAP(map + 1, 32767) == E_INVALIDARG);
    CHECK(SHGetInverseCMAP(map + 1, 32769) == E_INVALIDARG);
    CHECK(map[1] == 0x55 && map[32768] == 0x55);
    CHECK(SHGetInverseCMAP(slot + 1, sizeof(table)) == S_OK);
    memcpy(&table, slot + 1, sizeof(table));
    CHECK(table && slot[0] == 0x91 && slot[sizeof(slot) - 1] == 0x91);
    CHECK(SHGetInverseCMAP(map + 1, 32768) == S_OK);
    CHECK(map[0] == 0x55 && map[32769] == 0x55);
    CHECK(!memcmp(map + 1, table, 32768));
    CHECK(SHGetInverseCMAP(table, 32768) == E_POINTER);
    CHECK(table[0] == 0 && table[32767] == 255);
    CHECK(table[6536] == GetNearestPaletteIndex(full, RGB(0x31, 0x62, 0x41)));
    for (UINT i = 0; i < 32768; i += 353) {
        COLORREF rgb = RGB(((i >> 10) & 31) * 255 / 31, ((i >> 5) & 31) * 255 / 31, (i & 31) * 255 / 31);
        CHECK(table[i] == GetNearestPaletteIndex(full, rgb));
    }
    map[1] ^= 0xff;
    CHECK(map[1] != table[0]);
    CHECK(SHGetInverseCMAP((BYTE *)&again, sizeof(again)) == S_OK && again == table);
    CHECK(!SHCreateShellPalette((HDC)full) && GetLastError() == ERROR_INVALID_HANDLE);
    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc && !(GetDeviceCaps(dc, RASTERCAPS) & RC_PALETTE));
    HPALETTE stock = GetStockObject(DEFAULT_PALETTE);
    CHECK(SelectPalette(dc, full, FALSE) == stock);
    HPALETTE logical = SHCreateShellPalette(dc);
    CHECK(logical && logical != stock && logical != full && GetCurrentObject(dc, OBJ_PAL) == full);
    CHECK(GetPaletteEntries(stock, 0, 256, (PALETTEENTRY *)original) == 20);
    CHECK(GetPaletteEntries(logical, 0, 256, (PALETTEENTRY *)(raw + 1)) == 20);
    CHECK(!memcmp(raw + 1, original, 20 * sizeof(PALETTEENTRY)));
    PALETTEENTRY changed = {0x34, 0x12, 0x56, 0};
    CHECK(SetPaletteEntries(logical, 0, 1, &changed) == 1);
    CHECK(GetPaletteEntries(logical, 0, 1, (PALETTEENTRY *)(raw + 1)) == 1);
    CHECK(!memcmp(raw + 1, &changed, sizeof(changed)));
    CHECK(GetPaletteEntries(stock, 0, 1, (PALETTEENTRY *)(raw + 1)) == 1);
    CHECK(!memcmp(raw + 1, original, sizeof(changed)));
    CHECK(SelectPalette(dc, logical, FALSE) == full);
    CHECK(SelectPalette(dc, stock, FALSE) == logical);
    CHECK(DeleteObject(full) && DeleteObject(logical) && DeleteObject(reference));
    CHECK(DeleteDC(dc) && !SHCreateShellPalette(dc));
    CHECK(FreeLibrary(gdi) && FreeLibrary(shell));
    puts("shlwapi_palette ok");
    puts("PASS shlwapi_palette");
    return 0;
}
