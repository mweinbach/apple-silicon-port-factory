// OLE icon WMF ownership and offscreen playback through the public SDK ABI.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <ole2.h>

#define LOAD(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(ole && user && gdi);
    LOAD(ole, OleMetafilePictFromIconAndLabel);
    LOAD(ole, OleGetIconOfClass);
    LOAD(ole, OleGetIconOfFile);
    LOAD(ole, ReleaseStgMedium);
    LOAD(user, CreateIcon);
    LOAD(user, DestroyIcon);
    LOAD(user, GetSystemMetrics);
    LOAD(gdi, CreateCompatibleDC);
    LOAD(gdi, CreateCompatibleBitmap);
    LOAD(gdi, DeleteDC);
    LOAD(gdi, DeleteObject);
    LOAD(gdi, SelectObject);
    LOAD(gdi, SetMapMode);
    LOAD(gdi, SetWindowExtEx);
    LOAD(gdi, SetViewportExtEx);
    LOAD(gdi, PlayMetaFile);
    LOAD(gdi, GetPixel);
    LOAD(gdi, SetPixel);
    LOAD(gdi, GetMetaFileBitsEx);

    CHECK(!pOleGetIconOfFile(NULL, FALSE));
    CHECK(!pOleMetafilePictFromIconAndLabel(NULL, NULL, NULL, 0));
    static const CLSID missing = {
        0xec12800c, 0x4c21, 0x4ffe, {0xa1, 0xaf, 0xed, 0x04, 0xa4, 0x39, 0x10, 0x81}};
    CHECK(!pOleGetIconOfClass(&missing, L"", FALSE));

    const BYTE mask[2] = {0x40, 0};
    const BYTE xor_bits[8] = {0x33, 0x22, 0x11, 0, 0, 0, 0, 0};
    HICON icon = pCreateIcon(NULL, 2, 1, 1, 32, mask, xor_bits);
    CHECK(icon);
    STGMEDIUM medium = {0};
    medium.tymed = TYMED_MFPICT;
    medium.hMetaFilePict = pOleMetafilePictFromIconAndLabel(icon, NULL, L"source.dll", 19);
    CHECK(medium.hMetaFilePict);
    CHECK(pDestroyIcon(icon));

    METAFILEPICT *picture = (METAFILEPICT *)GlobalLock(medium.hMetaFilePict);
    CHECK(picture && picture->mm == MM_ANISOTROPIC && picture->xExt > 0 && picture->yExt > 0);
    HMETAFILE file = picture->hMF;
    GlobalUnlock(medium.hMetaFilePict);
    CHECK(file && pGetMetaFileBitsEx(file, 0, NULL) > 128);
    const int w = pGetSystemMetrics(SM_CXICON), h = pGetSystemMetrics(SM_CYICON);
    CHECK(w > 3 && h > 1);
    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP bmp = pCreateCompatibleBitmap(dc, w, h);
    HGDIOBJ old = pSelectObject(dc, bmp);
    CHECK(dc && bmp && old);
    CHECK(pSetMapMode(dc, MM_ANISOTROPIC));
    CHECK(pSetWindowExtEx(dc, w, h, NULL));
    CHECK(pSetViewportExtEx(dc, w, h, NULL));
    CHECK(pSetPixel(dc, w - 2, 1, 0x234567) == 0x234567);
    CHECK(pPlayMetaFile(dc, file));
    CHECK(pGetPixel(dc, 1, 1) == 0x332211);
    CHECK(pGetPixel(dc, w - 2, 1) == 0x234567);
    CHECK(pSelectObject(dc, old) == bmp);
    CHECK(pDeleteObject(bmp));
    CHECK(pDeleteDC(dc));
    pReleaseStgMedium(&medium);
    CHECK(pGetMetaFileBitsEx(file, 0, NULL) == 0);

    medium.tymed = TYMED_MFPICT;
    medium.hMetaFilePict = pOleGetIconOfFile(L"probe.olewmfmissing", TRUE);
    CHECK(medium.hMetaFilePict);
    picture = (METAFILEPICT *)GlobalLock(medium.hMetaFilePict);
    CHECK(picture && picture->xExt > picture->yExt && picture->hMF);
    GlobalUnlock(medium.hMetaFilePict);
    pReleaseStgMedium(&medium);
    puts("PASS ole_icons");
    return 0;
}
