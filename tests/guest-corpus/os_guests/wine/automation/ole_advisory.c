// Win64 OLE advisory vtables, enumerator ownership, drawing and media.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define LOAD(name)                                                             \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(ole, #name); \
    CHECK(p##name)

static ULONG refs = 1, views = 1, lists = 1;
static LONG errors, changes, saved, closed, renamed, draws, position;
static IAdviseSink sink;
static IViewObject view;
static IDataObject data;
static IEnumFORMATETC list;
static HGLOBAL delivered;

static ULONG WINAPI add_sink(IAdviseSink *self) {
    if (self != &sink)
        ++errors;
    return ++refs;
}
static ULONG WINAPI release_sink(IAdviseSink *self) {
    if (self != &sink || !refs)
        ++errors;
    return --refs;
}
static void WINAPI on_save(IAdviseSink *self) {
    if (self != &sink)
        ++errors;
    ++saved;
}
static void WINAPI on_close(IAdviseSink *self) {
    if (self != &sink)
        ++errors;
    ++closed;
}
static void WINAPI on_rename(IAdviseSink *self, IMoniker *name) {
    if (self != &sink || name != (IMoniker *)&view)
        ++errors;
    ++renamed;
}
static void WINAPI on_data(IAdviseSink *self, FORMATETC *fmt, STGMEDIUM *med) {
    if (self != &sink || !fmt || !med || fmt->cfFormat != CF_DIB || fmt->lindex != -1 ||
        fmt->dwAspect != DVASPECT_CONTENT) {
        ++errors;
        return;
    }
    if (changes == 0) {
        if (med->tymed || med->hGlobal || med->pUnkForRelease)
            ++errors;
    } else {
        if (med->tymed != TYMED_HGLOBAL || !med->hGlobal || med->hGlobal != delivered)
            ++errors;
        DWORD *p = GlobalLock(med->hGlobal);
        if (!p || *p != 0x76354113)
            ++errors;
        if (p)
            GlobalUnlock(med->hGlobal);
    }
    ++changes;
}
static HRESULT WINAPI get_data(IDataObject *self, FORMATETC *fmt, STGMEDIUM *med) {
    if (self != &data || !fmt || !med || fmt->cfFormat != CF_DIB || fmt->tymed != TYMED_HGLOBAL)
        return E_INVALIDARG;
    delivered = GlobalAlloc(GMEM_MOVEABLE, 4);
    if (!delivered)
        return E_OUTOFMEMORY;
    DWORD *p = GlobalLock(delivered);
    if (!p)
        return E_FAIL;
    *p = 0x76354113;
    GlobalUnlock(delivered);
    med->hGlobal = delivered;
    med->tymed = TYMED_HGLOBAL;
    med->pUnkForRelease = NULL;
    return S_OK;
}
static ULONG WINAPI release_formats(IEnumFORMATETC *self) {
    if (self != &list || !lists)
        ++errors;
    return --lists;
}
static HRESULT WINAPI next_format(IEnumFORMATETC *self, ULONG request, FORMATETC *fmt, ULONG *fetched) {
    if (self != &list || request != 1 || !fmt || fetched)
        return E_INVALIDARG;
    if (position++)
        return S_FALSE;
    *fmt = (FORMATETC){CF_DIB, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    return S_OK;
}
static HRESULT WINAPI enum_formats(IDataObject *self, DWORD direction, IEnumFORMATETC **out) {
    if (self != &data || direction != DATADIR_GET || !out)
        return E_INVALIDARG;
    *out = &list;
    position = 0;
    ++lists;
    return S_OK;
}
static HRESULT WINAPI view_qi(IViewObject *self, REFIID iid, void **out) {
    static const GUID want = {0x10d, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    if (!iid || !out || self != &view || memcmp(iid, &want, sizeof(want)))
        return E_NOINTERFACE;
    *out = &view;
    ++views;
    return S_OK;
}
static ULONG WINAPI release_view(IViewObject *self) {
    if (self != &view || !views)
        ++errors;
    return --views;
}
static HRESULT WINAPI draw(IViewObject *self, DWORD aspect, LONG index, void *pv, DVTARGETDEVICE *device,
                           HDC target, HDC hdc, LPCRECTL bounds, LPCRECTL window,
                           BOOL(STDMETHODCALLTYPE *cont)(ULONG_PTR), ULONG_PTR ctx) {
    ++draws;
    if (self != &view || aspect != DVASPECT_CONTENT || index != -1 || pv || device || target ||
        hdc != (HDC)0x1234567887654321ULL || !bounds || bounds->left != -5 || bounds->bottom != 103 ||
        window || cont || ctx)
        return E_INVALIDARG;
    return E_FAIL; // Require this exact HRESULT to reach OleDraw's caller.
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(CreateOleAdviseHolder);
    LOAD(CreateDataAdviseHolder);
    LOAD(OleDraw);
    LOAD(OleQueryCreateFromData);
    LOAD(OleDuplicateData);
    IAdviseSinkVtbl events = {.AddRef = add_sink,
                              .Release = release_sink,
                              .OnDataChange = on_data,
                              .OnRename = on_rename,
                              .OnSave = on_save,
                              .OnClose = on_close};
    sink.lpVtbl = &events;
    IViewObjectVtbl display = {.QueryInterface = view_qi, .Release = release_view, .Draw = draw};
    view.lpVtbl = &display;
    IDataObjectVtbl object = {.GetData = get_data, .EnumFormatEtc = enum_formats};
    data.lpVtbl = &object;
    IEnumFORMATETCVtbl kinds = {.Release = release_formats, .Next = next_format};
    list.lpVtbl = &kinds;

    IOleAdviseHolder *holder = NULL;
    CHECK(pCreateOleAdviseHolder(NULL) == E_POINTER);
    CHECK(pCreateOleAdviseHolder(&holder) == S_OK && holder);
    DWORD cookie = 0;
    CHECK(IOleAdviseHolder_Advise(holder, &sink, &cookie) == S_OK && cookie == 1 && refs == 2);
    CHECK(IOleAdviseHolder_SendOnSave(holder) == S_OK && saved == 1);
    CHECK(IOleAdviseHolder_SendOnRename(holder, (IMoniker *)&view) == S_OK && renamed == 1);
    CHECK(IOleAdviseHolder_SendOnClose(holder) == S_OK && closed == 1);
    IEnumSTATDATA *it = NULL;
    CHECK(IOleAdviseHolder_EnumAdvise(holder, &it) == S_OK && it);
    CHECK(IOleAdviseHolder_Unadvise(holder, cookie) == S_OK);
    CHECK(IOleAdviseHolder_Unadvise(holder, cookie) == OLE_E_NOCONNECTION);
    CHECK(IOleAdviseHolder_Release(holder) == 1);
    STATDATA row = {0};
    CHECK(IEnumSTATDATA_Next(it, 1, &row, NULL) == S_OK && row.pAdvSink == &sink);
    CHECK(row.dwConnection == cookie && row.formatetc.lindex == -1 && !row.formatetc.ptd);
    IAdviseSink_Release(row.pAdvSink);
    CHECK(IEnumSTATDATA_Next(it, 1, &row, NULL) == S_FALSE);
    CHECK(IEnumSTATDATA_Release(it) == 0 && refs == 1);

    IDataAdviseHolder *h = NULL;
    CHECK(pCreateDataAdviseHolder(&h) == S_OK && h);
    FORMATETC fmt = {CF_DIB, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    CHECK(IDataAdviseHolder_Advise(h, NULL, &fmt, ADVF_NODATA | ADVF_PRIMEFIRST | ADVF_ONLYONCE, &sink,
                                   &cookie) == S_OK);
    CHECK(changes == 1 && refs == 1 && IDataAdviseHolder_Unadvise(h, cookie) == OLE_E_NOCONNECTION);
    CHECK(IDataAdviseHolder_Advise(h, &data, &fmt, 0, &sink, &cookie) == S_OK && refs == 2);
    CHECK(IDataAdviseHolder_SendOnDataChange(h, &data, 0, 0) == S_OK);
    CHECK(changes == 2 && !errors && delivered && GlobalFlags(delivered) == GMEM_INVALID_HANDLE);
    CHECK(IDataAdviseHolder_Release(h) == 0 && refs == 1);
    CHECK(pOleQueryCreateFromData(&data) == OLE_S_STATIC && lists == 1);
    RECT bounds = {-5, 9, 101, 103};
    CHECK(pOleDraw((IUnknown *)&view, DVASPECT_CONTENT, (HDC)0x1234567887654321ULL, &bounds) == E_FAIL);
    CHECK(draws == 1 && views == 1 && !errors);

    HGLOBAL src = GlobalAlloc(GMEM_MOVEABLE, 12);
    CHECK(src);
    char *bytes = GlobalLock(src);
    CHECK(bytes);
    memcpy(bytes, "hello world", 12);
    GlobalUnlock(src);
    HGLOBAL dest = pOleDuplicateData(src, CF_TEXT, 0);
    CHECK(dest && dest != src);
    CHECK(!GlobalFree(src));
    bytes = GlobalLock(dest);
    CHECK(bytes && !memcmp(bytes, "hello world", 12));
    GlobalUnlock(dest);
    CHECK(!GlobalFree(dest));
    CHECK(FreeLibrary(ole));
    puts("PASS ole_advisory");
    return 0;
}
