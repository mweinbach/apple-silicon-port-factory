// Exercise all stack slots and both default and caller-controlled OLE link caches.
// No interactive clipboard, external server, file or user input is involved.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#define LOAD(module, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
#define ID(x) {x, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID test_class = ID(0xd36b1082), link_id = ID(0x11d);
static const GUID persist_id = ID(0x10a);
static const GUID object_id = ID(0x112), cache_id = ID(0x128), data_id = ID(0x10e);
static IAdviseSink sink;
static IOleClientSite site;
static ULONG sink_refs = 1, site_refs = 1, deliveries, bad;
static const char text[] = "links A";
static const WCHAR wide[] = L"links W";
static FORMATETC fmt[2] = {
    {CF_TEXT, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
    {CF_UNICODETEXT, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
};
static HRESULT WINAPI sink_query(IAdviseSink *s, REFIID id, void **out) {
    (void)id;
    if (s != &sink || !out)
        return E_POINTER;
    ++sink_refs;
    *out = s;
    return S_OK;
}
static ULONG WINAPI sink_add(IAdviseSink *s) {
    if (s != &sink)
        ++bad;
    return ++sink_refs;
}
static ULONG WINAPI sink_release(IAdviseSink *s) {
    if (s != &sink)
        ++bad;
    return --sink_refs;
}
static void WINAPI notify(IAdviseSink *s, FORMATETC *f, STGMEDIUM *m) {
    if (s != &sink || !f || !m || !m->hGlobal || m->tymed != TYMED_HGLOBAL || f->lindex != -1 || f->ptd ||
        f->dwAspect != DVASPECT_CONTENT || (f->cfFormat != CF_TEXT && f->cfFormat != CF_UNICODETEXT)) {
        ++bad;
        return;
    }
    const void *p = GlobalLock(m->hGlobal);
    if (!p) {
        ++bad;
        return;
    }
    if (f->cfFormat == CF_TEXT) {
        if (memcmp(p, text, sizeof(text)))
            ++bad;
        deliveries |= 1;
    } else {
        if (memcmp(p, wide, sizeof(wide)))
            ++bad;
        deliveries |= 2;
    }
    GlobalUnlock(m->hGlobal);
}
static IAdviseSinkVtbl sink_methods = {
    .QueryInterface = sink_query,
    .AddRef = sink_add,
    .Release = sink_release,
    .OnDataChange = notify,
};
static HRESULT WINAPI site_query(IOleClientSite *s, REFIID id, void **out) {
    (void)id;
    if (s != &site || !out)
        return E_POINTER;
    ++site_refs;
    *out = s;
    return S_OK;
}
static ULONG WINAPI site_add(IOleClientSite *s) {
    if (s != &site)
        ++bad;
    return ++site_refs;
}
static ULONG WINAPI site_release(IOleClientSite *s) {
    if (s != &site)
        ++bad;
    return --site_refs;
}
static HRESULT WINAPI no_moniker(IOleClientSite *s, DWORD assign, DWORD which, IMoniker **out) {
    (void)s;
    (void)assign;
    (void)which;
    *out = NULL;
    return E_NOTIMPL;
}
static IOleClientSiteVtbl site_methods = {
    .QueryInterface = site_query,
    .AddRef = site_add,
    .Release = site_release,
    .GetMoniker = no_moniker,
};
static int present(IDataObject *d) {
    for (int i = 0; i < 2; ++i) {
        STGMEDIUM m = {0};
        CHECK(IDataObject_GetData(d, &fmt[i], &m) == S_OK);
        CHECK(m.tymed == TYMED_HGLOBAL && !m.pUnkForRelease);
        notify(&sink, &fmt[i], &m);
        CHECK(!bad && !GlobalFree(m.hGlobal));
    }
    return 0;
}
int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(ole, CoInitialize);
    LOAD(ole, CoUninitialize);
    LOAD(ole, CreateDataCache);
    LOAD(ole, CreateILockBytesOnHGlobal);
    LOAD(ole, StgCreateDocfileOnILockBytes);
    LOAD(ole, CreateFileMoniker);
    LOAD(ole, GetRunningObjectTable);
    LOAD(ole, OleCreateLinkEx);
    LOAD(ole, OleCreateLinkFromDataEx);
    LOAD(ole, OleCreateLinkToFileEx);
    LOAD(ole, OleLoad);
    CHECK(SUCCEEDED(pCoInitialize(NULL)));
    sink.lpVtbl = &sink_methods;
    site.lpVtbl = &site_methods;
    IStorage *stg[4];
    for (int i = 0; i < 4; ++i) {
        ILockBytes *bytes;
        CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &bytes) == S_OK);
        CHECK(pStgCreateDocfileOnILockBytes(bytes, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0,
                                            &stg[i]) == S_OK);
        ILockBytes_Release(bytes);
    }
    IOleCache2 *source;
    CHECK(pCreateDataCache(NULL, &test_class, &cache_id, (void **)&source) == S_OK);
    for (int i = 0; i < 2; ++i) {
        DWORD id = 0;
        CHECK(SUCCEEDED(IOleCache2_Cache(source, &fmt[i], 0, &id)) && id);
        SIZE_T n = i ? sizeof(wide) : sizeof(text);
        STGMEDIUM m = {.tymed = TYMED_HGLOBAL, .hGlobal = GlobalAlloc(GMEM_MOVEABLE, n)};
        CHECK(m.hGlobal);
        void *p = GlobalLock(m.hGlobal);
        CHECK(p);
        memcpy(p, i ? (const void *)wide : (const void *)text, n);
        GlobalUnlock(m.hGlobal);
        CHECK(IOleCache2_SetData(source, &fmt[i], &m, TRUE) == S_OK);
    }
    IRunningObjectTable *rot;
    IMoniker *mk;
    const WCHAR filename[] = L"C:\\ole-local-ex.dat";
    CHECK(pGetRunningObjectTable(0, &rot) == S_OK);
    CHECK(pCreateFileMoniker(filename, &mk) == S_OK);
    DWORD registration;
    CHECK(IRunningObjectTable_Register(rot, ROTFLAGS_REGISTRATIONKEEPSALIVE, (IUnknown *)source, mk,
                                       &registration) == S_OK);
    DWORD advice[2] = {ADVF_PRIMEFIRST, ADVF_PRIMEFIRST};
    DWORD cookie[2] = {99, 98};
    IDataObject *transfer = (IDataObject *)1;
    CHECK(pOleCreateLinkEx(mk, &data_id, 2, OLERENDER_FORMAT, 2, advice, fmt, NULL, NULL, NULL, stg[0],
                           (void **)&transfer) == E_INVALIDARG);
    CHECK(!transfer);
    CHECK(pOleCreateLinkEx(mk, &data_id, 0, OLERENDER_FORMAT, 2, advice, fmt, NULL, cookie, NULL, stg[0],
                           (void **)&transfer) == E_INVALIDARG);
    CHECK(!transfer);
    CHECK(pOleCreateLinkEx(mk, &data_id, 1, OLERENDER_FORMAT, 2, advice, fmt, NULL, NULL, NULL, stg[0],
                           (void **)&transfer) == S_OK);
    CHECK(!present(transfer) && deliveries == 3);
    deliveries = 0;
    IOleObject *pasted;
    CHECK(pOleCreateLinkFromDataEx(transfer, &object_id, 1, OLERENDER_FORMAT, 2, advice, fmt, &sink, cookie,
                                   &site, stg[1], (void **)&pasted) == S_OK);
    CHECK(deliveries == 3 && !bad && cookie[0] && cookie[1] && cookie[0] != cookie[1]);
    CHECK(site_refs == 2 && sink_refs == 3);
    IOleClientSite *got;
    CHECK(IOleObject_GetClientSite(pasted, &got) == S_OK && got == &site);
    IOleClientSite_Release(got);
    IDataObject *receiver;
    CHECK(IOleObject_QueryInterface(pasted, &data_id, (void **)&receiver) == S_OK);
    CHECK(IDataObject_DUnadvise(receiver, cookie[0]) == S_OK);
    CHECK(FAILED(IDataObject_DUnadvise(receiver, cookie[0])));
    CHECK(sink_refs == 2);
    IDataObject_Release(receiver);
    IOleObject_Release(pasted);
    CHECK(sink_refs == 1 && site_refs == 1);
    // Register the first real link as the source of a second one. The
    // second object's per-format sink then receives updates via DAdvise.
    IMoniker *published, *renamed;
    DWORD published_cookie;
    CHECK(pCreateFileMoniker(L"C:\\ole-published.dat", &published) == S_OK);
    CHECK(pCreateFileMoniker(L"C:\\ole-renamed.dat", &renamed) == S_OK);
    CHECK(IRunningObjectTable_Register(rot, ROTFLAGS_REGISTRATIONKEEPSALIVE, (IUnknown *)transfer, published,
                                       &published_cookie) == S_OK);
    IOleLink *consumer = NULL;
    deliveries = 0;
    CHECK(pOleCreateLinkEx(published, &link_id, 1, OLERENDER_FORMAT, 2, advice, fmt, &sink, cookie, NULL,
                           stg[3], (void **)&consumer) == S_OK);
    CHECK(deliveries == 3 && !bad && sink_refs == 3);
    IOleLink *producer;
    CHECK(IDataObject_QueryInterface(transfer, &link_id, (void **)&producer) == S_OK);
    deliveries = 0;
    CHECK(IOleLink_Update(producer, NULL) == S_OK);
    CHECK(deliveries == 3 && !bad);
    CHECK(IOleLink_QueryInterface(consumer, &data_id, (void **)&receiver) == S_OK);
    CHECK(IDataObject_DUnadvise(receiver, cookie[0]) == S_OK);
    CHECK(sink_refs == 2);
    deliveries = 0;
    CHECK(IOleLink_Update(producer, NULL) == S_OK);
    CHECK(deliveries == 2 && !bad);
    IOleObject *server;
    CHECK(IDataObject_QueryInterface(transfer, &object_id, (void **)&server) == S_OK);
    CHECK(IOleObject_SetMoniker(server, OLEWHICHMK_OBJFULL, renamed) == S_OK);
    IMoniker *reported;
    CHECK(IOleLink_GetSourceMoniker(consumer, &reported) == S_OK);
    CHECK(IMoniker_IsEqual(reported, renamed) == S_OK);
    IMoniker_Release(reported);
    CHECK(IOleObject_Close(server, OLECLOSE_NOSAVE) == S_OK);
    IUnknown *bound = (IUnknown *)1;
    CHECK(IOleLink_GetBoundSource(consumer, &bound) == E_FAIL && !bound);
    CHECK(IDataObject_DUnadvise(receiver, cookie[1]) == S_OK && sink_refs == 1);
    IDataObject_Release(receiver);
    IOleObject_Release(server);
    IOleLink_Release(consumer);
    CHECK(IRunningObjectTable_Revoke(rot, published_cookie) == S_OK);
    IMoniker_Release(renamed);
    IMoniker_Release(published);
    IPersistStorage *persist;
    CHECK(IOleLink_QueryInterface(producer, &persist_id, (void **)&persist) == S_OK);
    CHECK(IPersistStorage_SaveCompleted(persist, NULL) == E_UNEXPECTED);
    CHECK(IPersistStorage_HandsOffStorage(persist) == S_OK);
    CHECK(IPersistStorage_SaveCompleted(persist, NULL) == E_INVALIDARG);
    CHECK(IPersistStorage_SaveCompleted(persist, stg[0]) == S_OK);
    IPersistStorage_Release(persist);
    IOleLink_Release(producer);
    IDataObject_Release(transfer);
    IOleLink *from_file;
    CHECK(pOleCreateLinkToFileEx(filename, &link_id, 1, OLERENDER_FORMAT, 2, advice, fmt, NULL, NULL, NULL,
                                 stg[2], (void **)&from_file) == S_OK);
    CHECK(IOleLink_UnbindSource(from_file) == S_OK);
    CHECK(IOleLink_QueryInterface(from_file, &data_id, (void **)&receiver) == S_OK);
    CHECK(!present(receiver));
    IDataObject_Release(receiver);
    IOleLink_Release(from_file);
    CHECK(IRunningObjectTable_Revoke(rot, registration) == S_OK);
    IRunningObjectTable_Release(rot);
    IMoniker_Release(mk);
    CHECK(IOleCache2_Release(source) == 0);
    CHECK(pOleLoad(stg[0], &data_id, NULL, (void **)&receiver) == S_OK);
    CHECK(!present(receiver));
    IDataObject_Release(receiver);
    for (int i = 0; i < 4; ++i)
        IStorage_Release(stg[i]);
    pCoUninitialize();
    puts("PASS ole_link_ex");
    return 0;
}
