#undef _WIN32_WINNT
#include "check.h"
#define RESOLVE(name)                                                             \
    __typeof__(&name) use_##name = (__typeof__(&name))GetProcAddress(gdi, #name); \
    CHECK(use_##name != NULL)

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    RESOLVE(CreateCompatibleDC);
    RESOLVE(CreateCompatibleBitmap);
    RESOLVE(CreateDIBSection);
    RESOLVE(SelectObject);
    RESOLVE(DeleteObject);
    RESOLVE(DeleteDC);
    RESOLVE(SetPixelV);
    RESOLVE(GetPixel);
    RESOLVE(GdiGetBatchLimit);
    RESOLVE(GdiSetBatchLimit);
    RESOLVE(GdiFlush);
    RESOLVE(GetColorAdjustment);
    RESOLVE(SetColorAdjustment);
    RESOLVE(SetStretchBltMode);
    RESOLVE(SetDIBitsToDevice);
    RESOLVE(StretchDIBits);

    HDC dc = use_CreateCompatibleDC(NULL);
    HBITMAP bm = use_CreateCompatibleBitmap(dc, 8, 2);
    HGDIOBJ old = use_SelectObject(dc, bm);
    CHECK(dc && bm && old && old != HGDI_ERROR);
    DWORD prior = use_GdiGetBatchLimit();
    CHECK(prior && use_GdiSetBatchLimit(4) == prior);
    CHECK(use_GdiGetBatchLimit() == 4);
    CHECK(use_SetPixelV(dc, 0, 0, RGB(0x11, 0x22, 0x33)));
    CHECK(use_SetPixelV(dc, 1, 0, RGB(0x44, 0x55, 0x66)));
    CHECK(use_GdiFlush());
    CHECK(use_GetPixel(dc, 0, 0) == RGB(0x11, 0x22, 0x33));
    CHECK(use_GetPixel(dc, 1, 0) == RGB(0x44, 0x55, 0x66));
    CHECK(use_SetPixelV(dc, 1, 1, 0x123456));
    CHECK(use_GetPixel(dc, 1, 1) == 0x123456);

    struct {
        BITMAPINFOHEADER hdr;
        RGBQUAD palette[4];
    } image = {0};
    image.hdr.biSize = sizeof(BITMAPINFOHEADER);
    image.hdr.biWidth = 4;
    image.hdr.biHeight = 2;
    image.hdr.biPlanes = 1;
    image.hdr.biBitCount = 4;
    image.hdr.biCompression = BI_RLE4;
    image.hdr.biClrUsed = 4;
    image.palette[1].rgbRed = 255;
    image.palette[2].rgbGreen = 255;
    image.palette[3].rgbBlue = 255;
    const BYTE rle[] = {1, 0x10, 0, 2, 2, 0, 1, 0, 0, 0, 0, 4, 0x32, 0x10, 0, 1};
    image.hdr.biSizeImage = sizeof(rle);
    const BITMAPINFO *info = (BITMAPINFO *)&image;
    CHECK(use_SetDIBitsToDevice(dc, 0, 0, 4, 2, 0, 0, 0, 2, rle, info, DIB_RGB_COLORS) == 2);
    CHECK(use_GetPixel(dc, 0, 0) == RGB(0, 0, 255));
    CHECK(use_GetPixel(dc, 1, 0) == RGB(0, 255, 0));
    CHECK(use_GetPixel(dc, 1, 1) == 0x123456);
    image.hdr.biSizeImage = 5;
    CHECK(use_SetDIBitsToDevice(dc, 0, 0, 4, 2, 0, 0, 0, 2, rle, info, DIB_RGB_COLORS) == 0);
    image.hdr.biSizeImage = sizeof(rle);
    COLORADJUSTMENT ca;
    CHECK(use_GetColorAdjustment(dc, &ca));
    CHECK(ca.caSize == sizeof(ca) && ca.caFlags == 0);
    ca.caRedGamma = 9;
    CHECK(!use_SetColorAdjustment(dc, &ca));
    ca.caRedGamma = 10000;
    ca.caFlags = CA_NEGATIVE;
    CHECK(use_SetColorAdjustment(dc, &ca));
    CHECK(use_SetStretchBltMode(dc, HALFTONE));
    CHECK(use_StretchDIBits(dc, 4, 0, 4, 2, 0, 0, 4, 2, rle, info, DIB_RGB_COLORS, SRCCOPY) == 2);
    CHECK(use_GetPixel(dc, 4, 0) == RGB(255, 255, 0));
    CHECK(use_GetPixel(dc, 5, 0) == RGB(255, 0, 255));
    CHECK(use_GetPixel(dc, 4, 1) == RGB(0, 255, 255));
    CHECK(use_GetPixel(dc, 7, 1) == RGB(255, 255, 255));

    BITMAPINFO section = {0};
    section.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    section.bmiHeader.biWidth = 1;
    section.bmiHeader.biHeight = 1;
    section.bmiHeader.biPlanes = 1;
    section.bmiHeader.biBitCount = 32;
    DWORD *pixels;
    HBITMAP mapped = use_CreateDIBSection(dc, &section, DIB_RGB_COLORS, (void **)&pixels, NULL, 0);
    CHECK(mapped && pixels && use_SelectObject(dc, mapped) == bm);
    CHECK(use_SetPixelV(dc, 0, 0, RGB(11, 22, 33)));
    CHECK((pixels[0] & 0xffffff) == 0x0b1621);
    CHECK(use_GdiSetBatchLimit(0) == 4 && use_GdiGetBatchLimit() == prior);
    CHECK(use_SelectObject(dc, old) == mapped);
    CHECK(use_DeleteObject(mapped) && use_DeleteObject(bm) && use_DeleteDC(dc));
    puts("gdi SetPixelV batches, sparse RLE, color adjustments and direct DIB visibility passed");
    puts("PASS gdi_batch");
    return 0;
}
