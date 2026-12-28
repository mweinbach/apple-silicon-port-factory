// Exercise static OLE creation, cache aggregation, WMF ownership and drawing.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define LOAD(module, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)

#define OLE_ID(x) {x, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID dib_class = OLE_ID(0x316), wmf_class = OLE_ID(0x315);
static const GUID ole_id = OLE_ID(0x112), cache_id = OLE_ID(0x128);
static const GUID data_id = OLE_ID(0x10e), persist_id = OLE_ID(0x10a);
static const GUID view_id = OLE_ID(0x127);

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(ole && gdi);
    LOAD(ole, CreateDataCache);
    LOAD(ole, OleCreateStaticFromData);
    LOAD(ole, OleDraw);
    LOAD(ole, OleDuplicateData);
    LOAD(ole, ReleaseStgMedium);
    LOAD(ole, CreateILockBytesOnHGlobal);
    LOAD(ole, StgCreateDocfileOnILockBytes);
    LOAD(ole, ReadClassStg);
    LOAD(ole, ReadFmtUserTypeStg);
    LOAD(ole, CoTaskMemFree);
    LOAD(gdi, CreateCompatibleDC);
    LOAD(gdi, CreateBitmap);
    LOAD(gdi, SelectObject);
    LOAD(gdi, GetMapMode);
    LOAD(gdi, GetPixel);
    LOAD(gdi, DeleteObject);
    LOAD(gdi, DeleteDC);
    LOAD(gdi, SetMetaFileBitsEx);
    LOAD(gdi, GetMetaFileBitsEx);
    LOAD(gdi, DeleteMetaFile);

    const struct {
        BITMAPINFOHEADER header;
        DWORD color;
    } pixels = {{40, 1, 1, 1, 32, BI_RGB, 4, 1000, 1000, 0, 0}, 0x123456};
    const WORD wmf[] = {1,      9,    0x300, 19,   0, 0, 7, 0, 0, 7, 0, META_SETPIXEL,
                        0x3412, 0x56, 635,   1270, 3, 0, 0};
    for (int i = 0; i < 3; ++i) {
        const GUID *class_id = i == 2 ? &wmf_class : &dib_class;
        IOleCache2 *cache;
        CHECK(pCreateDataCache(NULL, class_id, &cache_id, (void **)&cache) == S_OK);
        IDataObject *source;
        CHECK(IOleCache2_QueryInterface(cache, &data_id, (void **)&source) == S_OK);
        FORMATETC fmt = {CF_DIB, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
        STGMEDIUM med = {.tymed = TYMED_HGLOBAL};
        HMETAFILE original = NULL;
        if (!i) {
            med.hGlobal = GlobalAlloc(GMEM_MOVEABLE, sizeof(pixels));
            CHECK(med.hGlobal);
            void *ptr = GlobalLock(med.hGlobal);
            CHECK(ptr);
            memcpy(ptr, &pixels, sizeof(pixels));
            GlobalUnlock(med.hGlobal);
        } else if (i == 1) {
            fmt.cfFormat = CF_BITMAP;
            fmt.tymed = med.tymed = TYMED_GDI;
            med.hBitmap = pCreateBitmap(1, 1, 1, 32, &pixels.color);
            CHECK(med.hBitmap);
        } else {
            fmt.cfFormat = CF_METAFILEPICT;
            fmt.tymed = med.tymed = TYMED_MFPICT;
            med.hMetaFilePict = GlobalAlloc(GMEM_MOVEABLE, sizeof(METAFILEPICT));
            CHECK(med.hMetaFilePict);
            METAFILEPICT *picture = GlobalLock(med.hMetaFilePict);
            CHECK(picture);
            picture->mm = MM_ANISOTROPIC;
            picture->xExt = 2540;
            picture->yExt = 1270;
            picture->hMF = original = pSetMetaFileBitsEx(sizeof(wmf), (const BYTE *)wmf);
            CHECK(original);
            GlobalUnlock(med.hMetaFilePict);
            HMETAFILE copy = (HMETAFILE)pOleDuplicateData(original, CF_METAFILEPICT, 0);
            CHECK(copy && copy != original);
            CHECK(pGetMetaFileBitsEx(copy, 0, NULL) == sizeof(wmf));
            CHECK(pDeleteMetaFile(copy));
        }
        CHECK(IOleCache2_SetData(cache, &fmt, &med, TRUE) == S_OK);
        IOleCache2_Release(cache);
        ILockBytes *bytes;
        IStorage *storage;
        CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &bytes) == S_OK);
        CHECK(pStgCreateDocfileOnILockBytes(bytes, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0,
                                            &storage) == S_OK);
        ILockBytes_Release(bytes);
        IOleObject *object = (IOleObject *)1;
        CHECK(pOleCreateStaticFromData(source, &ole_id, OLERENDER_FORMAT, &fmt, NULL, NULL,
                                       (void **)&object) == E_INVALIDARG);
        CHECK(!object);
        CHECK(pOleCreateStaticFromData(source, &ole_id, OLERENDER_FORMAT, NULL, NULL, storage,
                                       (void **)&object) == E_INVALIDARG);
        CHECK(pOleCreateStaticFromData(source, &ole_id, OLERENDER_FORMAT, &fmt, NULL, storage,
                                       (void **)&object) == S_OK);
        CHECK(object);
        CHECK(IDataObject_Release(source) == 0);
        if (original)
            CHECK(pGetMetaFileBitsEx(original, 0, NULL) == 0);

        GUID recorded;
        CHECK(pReadClassStg(storage, &recorded) == S_OK);
        CHECK(!memcmp(&recorded, class_id, sizeof(recorded)));
        IPersistStorage *persist;
        CHECK(IOleObject_QueryInterface(object, &persist_id, (void **)&persist) == S_OK);
        CHECK(IPersistStorage_GetClassID(persist, &recorded) == S_OK);
        CHECK(!memcmp(&recorded, class_id, sizeof(recorded)));
        IPersistStorage_Release(persist);
        CLIPFORMAT format = 0;
        LPOLESTR type = NULL;
        CHECK(pReadFmtUserTypeStg(storage, &format, &type) == S_OK);
        CHECK(format == fmt.cfFormat);
        pCoTaskMemFree(type);
        IStream *stream;
        CHECK(IStorage_OpenStream(storage, L"\1Ole", NULL, STGM_SHARE_EXCLUSIVE, 0, &stream) == S_OK);
        IStream_Release(stream);
        CHECK(IStorage_OpenStream(storage, L"CONTENTS", NULL, STGM_SHARE_EXCLUSIVE, 0, &stream) == S_OK);
        DWORD magic;
        ULONG count;
        CHECK(IStream_Read(stream, &magic, sizeof(magic), &count) == S_OK && count == sizeof(magic));
        CHECK(i == 2 ? magic == 0x9ac6cdd7u : LOWORD(magic) == 0x4d42);
        IStream_Release(stream);

        IDataObject *cached;
        CHECK(IOleObject_QueryInterface(object, &data_id, (void **)&cached) == S_OK);
        CHECK(IDataObject_GetData(cached, &fmt, &med) == S_OK);
        CHECK(med.tymed == fmt.tymed);
        if (i == 2) {
            METAFILEPICT *picture = GlobalLock(med.hMetaFilePict);
            CHECK(picture && picture->mm == MM_ANISOTROPIC && picture->xExt == 2540 && picture->yExt == 1270);
            BYTE out[sizeof(wmf)];
            CHECK(pGetMetaFileBitsEx(picture->hMF, sizeof(out), out) == sizeof(out));
            CHECK(!memcmp(out, wmf, sizeof(out)));
            GlobalUnlock(med.hMetaFilePict);
        }
        pReleaseStgMedium(&med);
        IDataObject_Release(cached);
        IViewObject2 *view;
        CHECK(IOleObject_QueryInterface(object, &view_id, (void **)&view) == S_OK);
        SIZEL size;
        CHECK(IViewObject2_GetExtent(view, DVASPECT_CONTENT, -1, NULL, &size) == S_OK);
        if (i == 2)
            CHECK(size.cx == 2540 && size.cy == 1270);
        IViewObject2_Release(view);
        DWORD clear[24 * 12] = {0};
        HDC dc = pCreateCompatibleDC(NULL);
        HBITMAP bitmap = pCreateBitmap(24, 12, 1, 32, clear);
        CHECK(dc && bitmap);
        HGDIOBJ old = pSelectObject(dc, bitmap);
        CHECK(old && old != HGDI_ERROR);
        int mode = pGetMapMode(dc);
        RECT bounds = {2, 1, 22, 11};
        CHECK(pOleDraw((IUnknown *)object, DVASPECT_CONTENT, dc, &bounds) == S_OK);
        CHECK(pGetMapMode(dc) == mode);
        CHECK(pGetPixel(dc, 12, 6) == 0x563412);
        CHECK(pGetPixel(dc, 1, 1) == 0);
        CHECK(pSelectObject(dc, old) == bitmap);
        CHECK(pDeleteObject(bitmap));
        CHECK(pDeleteDC(dc));
        CHECK(IOleObject_Release(object) == 0);
        IStorage_Release(storage);
    }
    puts("PASS ole_static");
    return 0;
}
