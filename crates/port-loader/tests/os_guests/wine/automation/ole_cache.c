// Exercise OLE cache COM calls, DIB drawing and structured storage from Win64.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define LOAD(module, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
#define OLE_ID(x) {x, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID dib_class = OLE_ID(0x316);
static const GUID unknown_id = OLE_ID(0);
static const GUID cache_id = OLE_ID(0x128);
static const GUID data_id = OLE_ID(0x10e);
static const GUID view_id = OLE_ID(0x127);
static const GUID persist_id = OLE_ID(0x10a);
static const GUID no_class = {0};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(ole && gdi);
    LOAD(ole, CreateDataCache);
    LOAD(ole, OleDraw);
    LOAD(ole, ReleaseStgMedium);
    LOAD(ole, CreateILockBytesOnHGlobal);
    LOAD(ole, StgCreateDocfileOnILockBytes);
    LOAD(ole, WriteClassStg);
    LOAD(gdi, CreateCompatibleDC);
    LOAD(gdi, CreateBitmap);
    LOAD(gdi, SelectObject);
    LOAD(gdi, GetPixel);
    LOAD(gdi, DeleteObject);
    LOAD(gdi, DeleteDC);

    IOleCache2 *cache = (IOleCache2 *)1;
    CHECK(pCreateDataCache((IUnknown *)1, &dib_class, &cache_id, (void **)&cache) == E_INVALIDARG);
    CHECK(cache == NULL);
    FORMATETC fmt = {CF_DIB, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    struct {
        BITMAPINFOHEADER header;
        DWORD color[2];
    } pixels = {{40, 2, 1, 1, 32, BI_RGB, 8, 1000, 1000, 0, 0}, {0xff0000, 0x00ff00}};
    CHECK(sizeof(pixels) == 48);
    for (int i = 0; i < 2; ++i) {
        const GUID *class_id = i ? &no_class : &dib_class;
        ILockBytes *bytes;
        IStorage *storage;
        CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &bytes) == S_OK);
        CHECK(pStgCreateDocfileOnILockBytes(bytes, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0,
                                            &storage) == S_OK);
        ILockBytes_Release(bytes);
        CHECK(pWriteClassStg(storage, class_id) == S_OK);
        CHECK(pCreateDataCache(NULL, class_id, &cache_id, (void **)&cache) == S_OK);
        IPersistStorage *persist;
        IDataObject *data;
        IViewObject2 *view;
        IUnknown *one, *two;
        CHECK(IOleCache2_QueryInterface(cache, &persist_id, (void **)&persist) == S_OK);
        CHECK(IOleCache2_QueryInterface(cache, &data_id, (void **)&data) == S_OK);
        CHECK(IOleCache2_QueryInterface(cache, &view_id, (void **)&view) == S_OK);
        CHECK(IDataObject_QueryInterface(data, &unknown_id, (void **)&one) == S_OK);
        CHECK(IViewObject2_QueryInterface(view, &unknown_id, (void **)&two) == S_OK);
        CHECK(one == two);
        IUnknown_Release(one);
        IUnknown_Release(two);

        CHECK(IPersistStorage_InitNew(persist, storage) == S_OK);
        CHECK(IPersistStorage_InitNew(persist, storage) == CO_E_ALREADYINITIALIZED);
        DWORD id = 0;
        CHECK(IOleCache2_Cache(cache, &fmt, 0, &id) == (i ? S_OK : CACHE_S_SAMECACHE));
        CHECK(id == (i ? 2u : 1u));
        IEnumSTATDATA *it;
        CHECK(IOleCache2_EnumCache(cache, &it) == S_OK);
        STATDATA rows[3];
        ULONG count = 0;
        CHECK(IEnumSTATDATA_Next(it, 3, rows, &count) == S_FALSE);
        CHECK(count == 2 && rows[0].formatetc.cfFormat == CF_DIB && rows[1].formatetc.cfFormat == CF_BITMAP);
        CHECK(rows[0].dwConnection == id && rows[1].dwConnection == id);
        CHECK(!rows[0].pAdvSink && !rows[1].pAdvSink);
        IEnumSTATDATA_Release(it);
        STGMEDIUM med = {.tymed = TYMED_HGLOBAL, .hGlobal = GlobalAlloc(GMEM_MOVEABLE, sizeof(pixels))};
        CHECK(med.hGlobal);
        void *ptr = GlobalLock(med.hGlobal);
        CHECK(ptr);
        memcpy(ptr, &pixels, sizeof(pixels));
        GlobalUnlock(med.hGlobal);
        CHECK(IOleCache2_SetData(cache, &fmt, &med, FALSE) == S_OK);
        CHECK(GlobalFree(med.hGlobal) == NULL);
        CHECK(IDataObject_GetData(data, &fmt, &med) == S_OK);
        CHECK(med.tymed == TYMED_HGLOBAL && med.hGlobal && !med.pUnkForRelease);
        ptr = GlobalLock(med.hGlobal);
        CHECK(ptr && !memcmp(ptr, &pixels, sizeof(pixels)));
        GlobalUnlock(med.hGlobal);
        pReleaseStgMedium(&med);

        SIZEL size;
        CHECK(IViewObject2_GetExtent(view, DVASPECT_CONTENT, -1, NULL, &size) == S_OK);
        CHECK(size.cx == 200 && size.cy == 100);
        HDC dc = pCreateCompatibleDC(NULL);
        HBITMAP bitmap = pCreateBitmap(2, 1, 1, 32, NULL);
        CHECK(dc && bitmap);
        HGDIOBJ old = pSelectObject(dc, bitmap);
        CHECK(old && old != HGDI_ERROR);
        RECT bounds = {0, 0, 2, 1};
        CHECK(pOleDraw((IUnknown *)view, DVASPECT_CONTENT, dc, &bounds) == S_OK);
        CHECK(pGetPixel(dc, 0, 0) == RGB(255, 0, 0));
        CHECK(pGetPixel(dc, 1, 0) == RGB(0, 255, 0));
        CHECK(pSelectObject(dc, old) == bitmap);
        CHECK(pDeleteObject(bitmap));
        CHECK(pDeleteDC(dc));

        CHECK(IPersistStorage_IsDirty(persist) == S_OK);
        CHECK(IPersistStorage_Save(persist, storage, TRUE) == S_OK);
        CHECK(IPersistStorage_SaveCompleted(persist, NULL) == S_OK);
        CHECK(IPersistStorage_IsDirty(persist) == S_FALSE);
        IStream *stream;
        CHECK(IStorage_OpenStream(storage, i ? L"\2OlePres000" : L"CONTENTS", NULL,
                                  STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &stream) == S_OK);
        BYTE packet[88];
        ULONG offset = i ? 40 : 14;
        CHECK(IStream_Read(stream, packet, offset + sizeof(pixels), &count) == S_OK);
        CHECK(count == offset + sizeof(pixels));
        CHECK(i || (packet[0] == 'B' && packet[1] == 'M'));
        CHECK(!memcmp(packet + offset, &pixels, sizeof(pixels)));
        IStream_Release(stream);
        CHECK(IPersistStorage_HandsOffStorage(persist) == S_OK);
        IPersistStorage_Release(persist);
        IDataObject_Release(data);
        IViewObject2_Release(view);
        CHECK(IOleCache2_Release(cache) == 0);
        CHECK(pCreateDataCache(NULL, &no_class, &cache_id, (void **)&cache) == S_OK);
        CHECK(IOleCache2_QueryInterface(cache, &persist_id, (void **)&persist) == S_OK);
        CHECK(IOleCache2_QueryInterface(cache, &data_id, (void **)&data) == S_OK);
        CHECK(IPersistStorage_Load(persist, storage) == S_OK);
        CHECK(IOleCache2_DiscardCache(cache, DISCARDCACHE_NOSAVE) == S_OK);
        CHECK(IDataObject_GetData(data, &fmt, &med) == S_OK);
        ptr = GlobalLock(med.hGlobal);
        CHECK(ptr && !memcmp(ptr, &pixels, sizeof(pixels)));
        GlobalUnlock(med.hGlobal);
        pReleaseStgMedium(&med);
        IPersistStorage_Release(persist);
        IDataObject_Release(data);
        CHECK(IOleCache2_Release(cache) == 0);
        IStorage_Release(storage);
    }
    puts("PASS ole_cache");
    return 0;
}
