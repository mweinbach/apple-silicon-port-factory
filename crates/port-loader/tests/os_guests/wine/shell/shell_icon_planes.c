// COMCTL32 ImageList_GetIcon and IImageList::GetIcon. Independent readback
// of the HICON's color and AND planes, followed by a GDI destination check.
// No windows, user input, devices, files or host services are involved.
#undef _WIN32_WINNT
#include "check.h"
#include <commctrl.h>
#include <commoncontrols.h>

#define BIND(mod, ret, sym, ...)                                       \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(sym)
static const IID list_iid = {0x46eb5926, 0x582e, 0x4017, {0x9f, 0xdf, 0xe8, 0x99, 0x8d, 0xaa, 0x09, 0x50}};
static BOOL(WINAPI *read_icon)(HICON, ICONINFO *);
static LONG(WINAPI *get_bits)(HBITMAP, LONG, void *);
static BOOL(WINAPI *cleanup)(HGDIOBJ);
static int verify(HICON icon, const BYTE *color, BYTE and_bits) {
    ICONINFO ii = {0};
    BYTE pixels[16] = {0}, mask[2] = {0};
    CHECK(icon && read_icon(icon, &ii) && ii.fIcon && ii.hbmMask && ii.hbmColor);
    CHECK(get_bits(ii.hbmColor, 16, pixels) == 16 && !memcmp(pixels, color, 16));
    CHECK(get_bits(ii.hbmMask, 2, mask) == 2 && mask[0] == and_bits && mask[1] == 0);
    CHECK(cleanup(ii.hbmColor) && cleanup(ii.hbmMask));
    return 0;
}
static int exercise(HMODULE c, HMODULE u, HMODULE g) {
    BIND(c, HIMAGELIST, ImageList_Create, int, int, UINT, int, int);
    BIND(c, int, ImageList_Add, HIMAGELIST, HBITMAP, HBITMAP);
    BIND(c, BOOL, ImageList_SetOverlayImage, HIMAGELIST, int, int);
    BIND(c, HICON, ImageList_GetIcon, HIMAGELIST, int, UINT);
    BIND(c, int, ImageList_ReplaceIcon, HIMAGELIST, int, HICON);
    BIND(c, BOOL, ImageList_Destroy, HIMAGELIST);
    BIND(c, BOOL, ImageList_Draw, HIMAGELIST, int, HDC, int, int, UINT);
    BIND(c, HRESULT, HIMAGELIST_QueryInterface, HIMAGELIST, REFIID, void **);
    BIND(u, DWORD, GetSysColor, int);
    BIND(u, BOOL, DestroyIcon, HICON);
    BIND(u, HICON, CreateIcon, HINSTANCE, int, int, BYTE, BYTE, const BYTE *, const BYTE *);
    BIND(g, HBITMAP, CreateBitmap, int, int, UINT, UINT, const void *);
    BIND(g, HDC, CreateCompatibleDC, HDC);
    BIND(g, HBITMAP, CreateCompatibleBitmap, HDC, int, int);
    BIND(g, COLORREF, SetPixel, HDC, int, int, COLORREF);
    BIND(g, COLORREF, GetPixel, HDC, int, int);
    BIND(g, HGDIOBJ, SelectObject, HDC, HGDIOBJ);
    BIND(g, BOOL, DeleteDC, HDC);
    const BYTE source[] = {10,  20,  30, 255, 0,  0,  0,  0,   100, 80, 10, 128, 0, 0, 0, 0,
                           110, 220, 50, 128, 20, 30, 40, 128, 0,   0,  0,  0,   0, 0, 0, 0};
    const BYTE expected[] = {60, 120, 40, 255, 20, 30, 40, 128, 100, 80, 10, 128, 0, 0, 0, 0};
    const BYTE mask[] = {0x53, 0};
    HIMAGELIST list = ImageList_Create(4, 1, ILC_COLOR32 | ILC_MASK, 2, 1);
    HBITMAP color = CreateBitmap(8, 1, 1, 32, source), mono = CreateBitmap(8, 1, 1, 1, mask);
    CHECK(list && color && mono);
    CHECK(ImageList_Add(list, color, mono) == 0 && cleanup(color) && cleanup(mono));
    CHECK(ImageList_SetOverlayImage(list, 1, 15));
    HICON base = ImageList_GetIcon(list, 0, ILD_NORMAL);
    HICON layered = ImageList_GetIcon(list, 0, INDEXTOOVERLAYMASK(15) | ILD_TRANSPARENT);
    CHECK(!verify(base, source, 0x50) && !verify(layered, expected, 0x10));
    CHECK(!ImageList_GetIcon(list, -1, 0) && !ImageList_GetIcon(list, 2, ILD_SELECTED));

    BYTE selected[16];
    memcpy(selected, source, 16);
    COLORREF tint = GetSysColor(COLOR_HIGHLIGHT);
    for (int i = 0; i <= 8; i += 8) {
        selected[i] = (BYTE)((source[i] + GetBValue(tint)) / 2);
        selected[i + 1] = (BYTE)((source[i + 1] + GetGValue(tint)) / 2);
        selected[i + 2] = (BYTE)((source[i + 2] + GetRValue(tint)) / 2);
    }
    HICON tinted = ImageList_GetIcon(list, 0, ILD_SELECTED);
    CHECK(!verify(tinted, selected, 0x50) && DestroyIcon(tinted));

    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP target = CreateCompatibleBitmap(dc, 4, 1);
    CHECK(dc && target);
    HGDIOBJ old = SelectObject(dc, target);
    CHECK(SetPixel(dc, 3, 0, RGB(23, 76, 109)) == RGB(23, 76, 109));
    CHECK(ImageList_Draw(list, 0, dc, 0, 0, INDEXTOOVERLAYMASK(15) | ILD_TRANSPARENT));
    CHECK(GetPixel(dc, 0, 0) == RGB(40, 120, 60) && GetPixel(dc, 3, 0) == RGB(23, 76, 109));
    SelectObject(dc, old);
    CHECK(cleanup(target) && DeleteDC(dc));

    IImageList *object = NULL;
    CHECK(HIMAGELIST_QueryInterface(list, &list_iid, (void **)&object) == S_OK && object);
    BYTE output[10];
    memset(output, 0x5a, sizeof(output));
    HICON *slot = (HICON *)(output + 1), copy = NULL;
    CHECK(object->lpVtbl->GetIcon(object, 99, 0, slot) == E_FAIL);
    for (unsigned n = 0; n < sizeof(output); n++)
        CHECK(output[n] == 0x5a);
    CHECK(object->lpVtbl->GetIcon(object, 0, INDEXTOOVERLAYMASK(15), slot) == S_OK);
    memcpy(&copy, output + 1, sizeof(copy));
    CHECK(copy != layered && output[0] == 0x5a && output[9] == 0x5a);
    CHECK(object->lpVtbl->Release(object) == 1);
    CHECK(ImageList_Destroy(list));
    CHECK(!verify(base, source, 0x50) && !verify(copy, expected, 0x10));
    CHECK(DestroyIcon(base) && DestroyIcon(layered) && DestroyIcon(copy));

    // A monochrome icon has both planes in a double-height hbmMask.
    // The stored COLOR32 image has no alpha bytes of its own. Its mask
    // keeps the hidden pixels transparent when extracted as a color icon.
    const BYTE and_plane[] = {0x30, 0, 0xc0, 0}, xor_plane[] = {0x50, 0, 0xa0, 0};
    HICON mono_icon = CreateIcon(NULL, 4, 2, 1, 1, and_plane, xor_plane);
    list = ImageList_Create(4, 2, ILC_COLOR32 | ILC_MASK, 0, 1);
    CHECK(mono_icon && list);
    ICONINFO ii = {0};
    BYTE before[8], after[4], rgb[32] = {0};
    CHECK(read_icon(mono_icon, &ii) && !ii.hbmColor && ii.hbmMask);
    CHECK(get_bits(ii.hbmMask, 8, before) == 8 && cleanup(ii.hbmMask));
    CHECK(!memcmp(before, and_plane, 4) && !memcmp(before + 4, xor_plane, 4));
    CHECK(ImageList_ReplaceIcon(list, -1, mono_icon) == 0 && DestroyIcon(mono_icon));
    HICON painted = ImageList_GetIcon(list, 0, 0);
    CHECK(painted && ImageList_Destroy(list));
    CHECK(read_icon(painted, &ii) && ii.hbmColor && ii.hbmMask);
    CHECK(get_bits(ii.hbmColor, 32, rgb) == 32 && get_bits(ii.hbmMask, 4, after) == 4);
    CHECK(!memcmp(after, and_plane, 4));
    for (int n = 0; n < 8; ++n) {
        BYTE color = (n == 1 || n == 6) ? 255 : 0;
        CHECK(rgb[4 * n] == color && rgb[4 * n + 1] == color && rgb[4 * n + 2] == color);
    }
    CHECK(cleanup(ii.hbmMask) && cleanup(ii.hbmColor) && DestroyIcon(painted));
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    HMODULE c = LoadLibraryW(L"comctl32.dll"), v = LoadLibraryW(L"comctl32_v6.dll");
    CHECK(u && g && c && v);
    read_icon = (void *)GetProcAddress(u, "GetIconInfo");
    get_bits = (void *)GetProcAddress(g, "GetBitmapBits");
    cleanup = (void *)GetProcAddress(g, "DeleteObject");
    CHECK(read_icon && get_bits && cleanup);
    CHECK(!exercise(c, u, g) && !exercise(v, u, g));
    puts("shell_icon_planes ok");
    puts("PASS shell_icon_planes");
    return 0;
}
