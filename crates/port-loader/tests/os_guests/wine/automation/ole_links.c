// Standard OLE links using a synthetic in-process ROT registration only.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#define LOAD(module, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
#define OLE_ID(x) {x, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID dib_class = OLE_ID(0x316), link_class = OLE_ID(0x300);
static const GUID link_id = OLE_ID(0x11d), object_id = OLE_ID(0x112);
static const GUID cache_id = OLE_ID(0x128), data_id = OLE_ID(0x10e);
static const GUID persist_id = OLE_ID(0x10a), factory_id = OLE_ID(1);
static ULONG refs = 1, queries, fetches;
static IStream *encoded;
static CLIPFORMAT expect_cf;
static DWORD expect_tymed;
static IDataObject transfer;

static ULONG WINAPI add(IDataObject *self) {
    if (self != &transfer)
        return 0;
    return ++refs;
}
static ULONG WINAPI release(IDataObject *self) {
    if (self != &transfer || !refs)
        return 0;
    return --refs;
}
static HRESULT WINAPI qi(IDataObject *self, REFIID id, void **out) {
    (void)id;
    *out = self;
    add(self);
    return S_OK;
}
static HRESULT WINAPI query(IDataObject *self, FORMATETC *f) {
    ++queries;
    if (self != &transfer || !f || f->ptd || f->dwAspect != DVASPECT_CONTENT || f->lindex != -1 ||
        f->cfFormat != expect_cf || f->tymed != expect_tymed)
        return DV_E_FORMATETC;
    return S_OK;
}
static HRESULT WINAPI get(IDataObject *self, FORMATETC *f, STGMEDIUM *out) {
    ++fetches;
    if (query(self, f) != S_OK || !encoded || f->tymed != TYMED_ISTREAM)
        return DV_E_FORMATETC;
    out->tymed = TYMED_ISTREAM;
    out->pstm = encoded;
    out->pUnkForRelease = NULL;
    IStream_AddRef(encoded);
    return S_OK;
}
static IDataObjectVtbl methods = {
    .QueryInterface = qi,
    .AddRef = add,
    .Release = release,
    .GetData = get,
    .QueryGetData = query,
};

static int put(IOleCache2 *cache, FORMATETC *fmt, DWORD color) {
    struct {
        BITMAPINFOHEADER header;
        DWORD color;
    } pixels = {{40, 1, 1, 1, 32, BI_RGB, 4, 1000, 1000, 0, 0}, color};
    STGMEDIUM med = {.tymed = TYMED_HGLOBAL, .hGlobal = GlobalAlloc(GMEM_MOVEABLE, sizeof(pixels))};
    CHECK(med.hGlobal);
    void *data = GlobalLock(med.hGlobal);
    CHECK(data);
    memcpy(data, &pixels, sizeof(pixels));
    GlobalUnlock(med.hGlobal);
    CHECK(IOleCache2_SetData(cache, fmt, &med, TRUE) == S_OK);
    return 0;
}
static int check_color(IOleLink *link, FORMATETC *fmt, DWORD color) {
    IDataObject *data;
    CHECK(IOleLink_QueryInterface(link, &data_id, (void **)&data) == S_OK);
    STGMEDIUM med;
    CHECK(IDataObject_GetData(data, fmt, &med) == S_OK);
    CHECK(med.tymed == TYMED_HGLOBAL && med.hGlobal && !med.pUnkForRelease);
    DWORD *bytes = GlobalLock(med.hGlobal);
    CHECK(bytes && bytes[10] == color);
    GlobalUnlock(med.hGlobal);
    CHECK(!GlobalFree(med.hGlobal));
    IDataObject_Release(data);
    return 0;
}
int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(ole && user);
    LOAD(ole, CoInitialize);
    LOAD(ole, CoUninitialize);
    LOAD(ole, CoGetClassObject);
    LOAD(ole, CoTaskMemFree);
    LOAD(ole, GetRunningObjectTable);
    LOAD(ole, CreateFileMoniker);
    LOAD(ole, CreateDataCache);
    LOAD(ole, CreateILockBytesOnHGlobal);
    LOAD(ole, StgCreateDocfileOnILockBytes);
    LOAD(ole, CreateStreamOnHGlobal);
    LOAD(ole, OleSaveToStream);
    LOAD(ole, WriteClassStm);
    LOAD(ole, ReadClassStg);
    LOAD(ole, OleCreateLink);
    LOAD(ole, OleCreateLinkToFile);
    LOAD(ole, OleCreateLinkFromData);
    LOAD(ole, OleQueryLinkFromData);
    LOAD(ole, OleLoad);
    LOAD(user, RegisterClipboardFormatW);
    CHECK(SUCCEEDED(pCoInitialize(NULL)));
    IClassFactory *factory;
    CHECK(pCoGetClassObject(&link_class, CLSCTX_INPROC_SERVER, NULL, &factory_id, (void **)&factory) == S_OK);
    IOleLink *blank;
    CHECK(IClassFactory_CreateInstance(factory, NULL, &link_id, (void **)&blank) == S_OK);
    DWORD options = 0;
    CHECK(IOleLink_GetUpdateOptions(blank, &options) == S_OK && options == OLEUPDATE_ALWAYS);
    CHECK(IOleLink_SetUpdateOptions(blank, 2) == E_INVALIDARG);
    CHECK(IOleLink_SetUpdateOptions(blank, OLEUPDATE_ONCALL) == S_OK);
    CHECK(IOleLink_GetUpdateOptions(blank, &options) == S_OK && options == OLEUPDATE_ONCALL);
    IOleLink_Release(blank);
    IClassFactory_Release(factory);

    transfer.lpVtbl = &methods;
    expect_cf = (CLIPFORMAT)pRegisterClipboardFormatW(L"Link Source Descriptor");
    expect_tymed = TYMED_HGLOBAL;
    CHECK(pOleQueryLinkFromData(&transfer) == S_FALSE);
    expect_cf = (CLIPFORMAT)pRegisterClipboardFormatW(L"FileNameW");
    CHECK(pOleQueryLinkFromData(&transfer) == S_OK);
    expect_cf = (CLIPFORMAT)pRegisterClipboardFormatW(L"FileName");
    CHECK(pOleQueryLinkFromData(&transfer) == S_OK);
    expect_cf = (CLIPFORMAT)pRegisterClipboardFormatW(L"Link Source");
    expect_tymed = TYMED_ISTREAM;
    CHECK(pOleQueryLinkFromData(&transfer) == S_OK);
    CHECK(!fetches && refs == 1 && queries >= 4);

    IStorage *storage[3];
    for (int i = 0; i < 3; ++i) {
        ILockBytes *bytes;
        CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &bytes) == S_OK);
        CHECK(pStgCreateDocfileOnILockBytes(bytes, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0,
                                            &storage[i]) == S_OK);
        ILockBytes_Release(bytes);
    }
    IOleCache2 *source;
    CHECK(pCreateDataCache(NULL, &dib_class, &cache_id, (void **)&source) == S_OK);
    FORMATETC fmt = {CF_DIB, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    CHECK(!put(source, &fmt, 0x113355));
    IRunningObjectTable *table;
    CHECK(pGetRunningObjectTable(0, &table) == S_OK);
    const WCHAR filename[] = L"C:\\ole-rot-sample.dat";
    IMoniker *mk;
    CHECK(pCreateFileMoniker(filename, &mk) == S_OK);
    DWORD cookie;
    CHECK(IRunningObjectTable_Register(table, ROTFLAGS_REGISTRATIONKEEPSALIVE, (IUnknown *)source, mk,
                                       &cookie) == S_OK);
    IOleLink *link = (IOleLink *)1;
    CHECK(pOleCreateLink(mk, &link_id, OLERENDER_FORMAT, NULL, NULL, storage[0], (void **)&link) ==
          E_INVALIDARG);
    CHECK(!link);
    CHECK(pOleCreateLink(mk, &link_id, OLERENDER_FORMAT, &fmt, NULL, storage[0], (void **)&link) == S_OK);
    CHECK(!check_color(link, &fmt, 0x113355));
    WCHAR *display = NULL;
    CHECK(IOleLink_GetSourceDisplayName(link, &display) == S_OK);
    CHECK(display && !wcscmp(display, filename));
    pCoTaskMemFree(display);
    IUnknown *bound;
    CHECK(IOleLink_GetBoundSource(link, &bound) == S_OK && bound);
    IUnknown_Release(bound);
    CHECK(IOleLink_UnbindSource(link) == S_OK);
    CHECK(IOleLink_GetBoundSource(link, &bound) == E_FAIL && !bound);
    CHECK(IOleLink_BindIfRunning(link) == S_OK);
    CHECK(!put(source, &fmt, 0x224466));
    CHECK(IOleLink_Update(link, NULL) == S_OK);
    CHECK(!check_color(link, &fmt, 0x224466));
    IPersistStorage *persist;
    CHECK(IOleLink_QueryInterface(link, &persist_id, (void **)&persist) == S_OK);
    CHECK(IPersistStorage_IsDirty(persist) == S_OK);
    CHECK(IPersistStorage_Save(persist, storage[0], TRUE) == S_OK);
    CHECK(IPersistStorage_SaveCompleted(persist, NULL) == S_OK);
    CHECK(IPersistStorage_IsDirty(persist) == S_FALSE);
    IPersistStorage_Release(persist);
    GUID class_id;
    CHECK(pReadClassStg(storage[0], &class_id) == S_OK && !memcmp(&class_id, &link_class, 16));
    IStream *stream;
    CHECK(IStorage_OpenStream(storage[0], L"\1Ole", NULL, STGM_SHARE_EXCLUSIVE, 0, &stream) == S_OK);
    DWORD header[5];
    ULONG n;
    CHECK(IStream_Read(stream, header, sizeof(header), &n) == S_OK && n == sizeof(header));
    CHECK(header[0] == 0x02000001 && header[1] == 1 && header[2] == 1);
    CHECK(!header[3] && !header[4]);
    IStream_Release(stream);
    IOleLink_Release(link);

    IOleObject *ole_object;
    CHECK(pOleCreateLinkToFile(filename, &object_id, OLERENDER_DRAW, NULL, NULL, storage[1],
                               (void **)&ole_object) == S_OK);
    CHECK(IOleObject_QueryInterface(ole_object, &link_id, (void **)&link) == S_OK);
    CHECK(!check_color(link, &fmt, 0x224466));
    IOleLink_Release(link);
    IOleObject_Release(ole_object);
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &encoded) == S_OK);
    CHECK(pOleSaveToStream((IPersistStream *)mk, encoded) == S_OK);
    CHECK(pWriteClassStm(encoded, &dib_class) == S_OK);
    CHECK(pOleCreateLinkFromData(&transfer, &link_id, OLERENDER_NONE, NULL, NULL, storage[2],
                                 (void **)&link) == S_OK);
    CHECK(fetches == 1 && refs == 1);
    IMoniker *stored;
    CHECK(IOleLink_GetSourceMoniker(link, &stored) == S_OK);
    CHECK(IMoniker_IsEqual(stored, mk) == S_OK);
    IMoniker_Release(stored);
    IOleLink_Release(link);
    CHECK(IStream_Release(encoded) == 0);
    CHECK(IRunningObjectTable_Revoke(table, cookie) == S_OK);
    IRunningObjectTable_Release(table);
    IMoniker_Release(mk);
    CHECK(IOleCache2_Release(source) == 0);

    CHECK(pOleLoad(storage[0], &link_id, NULL, (void **)&link) == S_OK);
    CHECK(!check_color(link, &fmt, 0x224466));
    CHECK(IOleLink_BindIfRunning(link) == S_FALSE);
    CHECK(IOleLink_GetBoundSource(link, &bound) == E_FAIL && !bound);
    IOleLink_Release(link);
    for (int i = 0; i < 3; ++i)
        IStorage_Release(storage[i]);
    pCoUninitialize();
    puts("PASS ole_links");
    return 0;
}
