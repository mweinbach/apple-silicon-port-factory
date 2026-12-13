// In-memory OLE handler, class factory, cache and separate presentation data.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(ole, #name); \
    CHECK(p##name)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID cls = {0xc9533317, 0x62b0, 0x4216, {0x85, 0xac, 0xd0, 0x63, 0x6a, 0x70, 0x14, 0xd1}};
static const GUID object_id = OLEID(0x112), persist_id = OLEID(0x10a), cache_id = OLEID(0x128);
static const GUID unknown_id = OLEID(0), factory_id = OLEID(1);
static __typeof__(&OleCreateDefaultHandler) make_handler;
static int calls;
static ULONG refs = 1;

static HRESULT WINAPI query(IClassFactory *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &factory_id, 16) && memcmp(iid, &unknown_id, 16))
        return E_NOINTERFACE;
    ++refs;
    *out = self;
    return S_OK;
}
static ULONG WINAPI add(IClassFactory *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI release(IClassFactory *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    ++calls;
    return make_handler(&cls, outer, iid, out);
}

typedef struct {
    OLESTREAM stream;
    DWORD size, cursor;
    BYTE data[8192];
} Wire;
static DWORD CALLBACK read_bytes(OLESTREAM *stream, void *dst, DWORD size) {
    Wire *wire = (Wire *)stream;
    if (size > wire->size - wire->cursor)
        return 0;
    memcpy(dst, wire->data + wire->cursor, size);
    wire->cursor += size;
    return size;
}
static DWORD CALLBACK write_bytes(OLESTREAM *stream, const void *src, DWORD size) {
    Wire *wire = (Wire *)stream;
    if (size > sizeof(wire->data) - wire->size)
        return 0;
    memcpy(wire->data + wire->size, src, size);
    wire->size += size;
    return size;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(OleCreateDefaultHandler);
    LOAD(OleCreateEmbeddingHelper);
    LOAD(OleRun);
    LOAD(OleIsRunning);
    LOAD(OleLoad);
    LOAD(CreateILockBytesOnHGlobal);
    LOAD(StgCreateDocfileOnILockBytes);
    LOAD(CreateStreamOnHGlobal);
    LOAD(WriteFmtUserTypeStg);
    LOAD(OleConvertOLESTREAMToIStorageEx);
    LOAD(OleConvertIStorageToOLESTREAMEx);
    LOAD(ReleaseStgMedium);
    make_handler = pOleCreateDefaultHandler;
    IClassFactoryVtbl table = {query, add, release, create, NULL};
    IClassFactory factory = {&table};
    IOleObject *object = NULL;
    CHECK(pOleCreateDefaultHandler(&cls, (IUnknown *)&factory, &object_id, (void **)&object) ==
              CLASS_E_NOAGGREGATION &&
          !object);
    CHECK(pOleCreateEmbeddingHelper(&cls, NULL, EMBDHLP_INPROC_SERVER | EMBDHLP_DELAYCREATE, &factory,
                                    &object_id, (void **)&object) == S_OK &&
          object);
    CHECK(!calls && !pOleIsRunning(object));
    CHECK(pOleRun((IUnknown *)object) == S_OK && calls == 1);
    CHECK(pOleIsRunning(object));
    CHECK(IOleObject_Close(object, OLECLOSE_NOSAVE) == S_OK);
    CHECK(!pOleIsRunning(object));
    CHECK(IOleObject_Release(object) == 0 && refs == 1);

    CHECK(pOleCreateDefaultHandler(&cls, NULL, &object_id, (void **)&object) == S_OK);
    IUnknown *from_object = NULL, *from_cache = NULL;
    IOleCache2 *cache = NULL;
    IPersistStorage *persist = NULL;
    CHECK(IOleObject_QueryInterface(object, &unknown_id, (void **)&from_object) == S_OK);
    CHECK(IOleObject_QueryInterface(object, &cache_id, (void **)&cache) == S_OK);
    CHECK(IOleCache2_QueryInterface(cache, &unknown_id, (void **)&from_cache) == S_OK &&
          from_cache == from_object);
    IOleCache2_Release(cache);
    IUnknown_Release(from_object);
    IUnknown_Release(from_cache);
    CHECK(IOleObject_QueryInterface(object, &persist_id, (void **)&persist) == S_OK);
    BYTE id[17] = {0};
    CHECK(IOleObject_GetUserClassID(object, (CLSID *)(id + 1)) == S_OK && !memcmp(id + 1, &cls, 16));
    SIZEL ext = {0};
    CHECK(IOleObject_GetExtent(object, DVASPECT_CONTENT, &ext) == OLE_E_BLANK);
    CHECK(IOleObject_IsUpToDate(object) == OLE_E_NOTRUNNING);

    ILockBytes *backing = NULL;
    IStorage *storage = NULL;
    const DWORD mode = STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_CREATE;
    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    CHECK(IStorage_SetClass(storage, &cls) == S_OK);
    CHECK(IPersistStorage_InitNew(persist, storage) == S_OK);
    IStream *ole_header = NULL;
    CHECK(IStorage_OpenStream(storage, L"\1Ole", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &ole_header) ==
          S_OK);
    DWORD header[5], expected[5] = {0x02000001, 0, 0, 0, 0};
    ULONG got;
    CHECK(IStream_Read(ole_header, header, sizeof(header), &got) == S_OK && got == sizeof(header));
    CHECK(!memcmp(header, expected, sizeof(header)));
    IStream_Release(ole_header);
    CHECK(IPersistStorage_HandsOffStorage(persist) == S_OK);
    IPersistStorage_Release(persist);
    CHECK(IOleObject_Release(object) == 0);
    CHECK(pWriteFmtUserTypeStg(storage, CF_TEXT, L"Snapshot") == S_OK);

    const BYTE wmf[] = {1, 0, 9, 0, 0, 3, 12, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0};
    STGMEDIUM medium = {0};
    medium.tymed = TYMED_HGLOBAL;
    medium.hGlobal = GlobalAlloc(GMEM_MOVEABLE, sizeof(wmf));
    CHECK(medium.hGlobal);
    BYTE *bits = GlobalLock(medium.hGlobal);
    CHECK(bits);
    memcpy(bits, wmf, sizeof(wmf));
    GlobalUnlock(medium.hGlobal);
    OLESTREAMVTBL methods = {read_bytes, write_bytes};
    Wire wire = {0};
    wire.stream.lpstbl = &methods;
    CHECK(pOleConvertIStorageToOLESTREAMEx(storage, CF_METAFILEPICT, 243, 996, 500, &medium, &wire.stream) ==
              E_INVALIDARG &&
          !wire.size);
    CHECK(pOleConvertIStorageToOLESTREAMEx(storage, CF_METAFILEPICT, 243, 996, sizeof(wmf), &medium,
                                           &wire.stream) == S_OK);
    CHECK(wire.size > 512 && !memcmp(wire.data + wire.size - sizeof(wmf), wmf, sizeof(wmf)));
    CHECK(GlobalSize(medium.hGlobal) >= sizeof(wmf));
    pReleaseStgMedium(&medium);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);

    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    medium.tymed = TYMED_ISTREAM;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &medium.pstm) == S_OK);
    CLIPFORMAT format = 0;
    LONG width = 0, height = 0;
    DWORD size = 0;
    CHECK(pOleConvertOLESTREAMToIStorageEx(&wire.stream, storage, &format, &width, &height, &size, &medium) ==
          S_OK);
    CHECK(format == CF_METAFILEPICT && width == 243 && height == 996 && size == sizeof(wmf));
    CHECK(wire.cursor == wire.size);
    LARGE_INTEGER zero = {0};
    BYTE readback[sizeof(wmf)];
    CHECK(IStream_Seek(medium.pstm, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IStream_Read(medium.pstm, readback, sizeof(wmf), &got) == S_OK && got == sizeof(wmf));
    CHECK(!memcmp(wmf, readback, sizeof(wmf)));
    pReleaseStgMedium(&medium);
    CHECK(IStorage_OpenStream(storage, L"\2OlePres000", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0,
                              &ole_header) == STG_E_FILENOTFOUND);
    CHECK(pOleLoad(storage, &object_id, NULL, (void **)&object) == S_OK && object);
    CHECK(IOleObject_Release(object) == 0);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);
    puts("PASS ole_handler");
    return 0;
}
