#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <oleidl.h>
#include <ocidl.h>

/* Guest callbacks cross the native helper and can call a second helper from
 * QueryInterface. Keep the GUIDs local so the probe needs only kernel32. */
static const IID unknown_id = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID window_id = {0x114, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID dispatch_id = {0x20400, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID container_id = {0xb196b284, 0xbab4, 0x101a, {0xb6, 0x9c, 0, 0xaa, 0, 0x34, 0x1d, 7}};
static const IID zero_id = {0};
typedef struct {
    const IID *iid;
    DWORD offset;
} Entry;
typedef HRESULT(WINAPI *Search)(void *, const Entry *, REFIID, void **);
static Search search;

typedef struct Window {
    ULONG refs;
    IOleWindow iface;
} Window;
static HRESULT WINAPI window_query(IOleWindow *self, REFIID iid, void **out) {
    const Entry interfaces[] = {{&window_id, offsetof(Window, iface)}, {NULL, 0}};
    return search(CONTAINING_RECORD(self, Window, iface), interfaces, iid, out);
}
static ULONG WINAPI window_add(IOleWindow *self) {
    return ++CONTAINING_RECORD(self, Window, iface)->refs;
}
static ULONG WINAPI window_release(IOleWindow *self) {
    return --CONTAINING_RECORD(self, Window, iface)->refs;
}
static HRESULT WINAPI window_get(IOleWindow *self, HWND *out) {
    if (CONTAINING_RECORD(self, Window, iface)->refs != 2)
        return E_UNEXPECTED;
    *out = (HWND)(uintptr_t)0x123456789abc;
    return S_OK;
}
static IOleWindowVtbl window_vt = {window_query, window_add, window_release, window_get, NULL};

static ULONG refs_container = 1, refs_point = 1, refs_sink = 1, refs_enum = 1;
static IConnectionPoint point;
static IDispatch sink;
static IEnumConnections connections;
static int attached, enumerated, invoked;

static HRESULT WINAPI sink_query(IDispatch *self, REFIID iid, void **out) {
    const Entry entries[] = {{&dispatch_id, 0}, {NULL, 0}};
    return search(self, entries, iid, out);
}
static ULONG WINAPI sink_add(IDispatch *self) {
    (void)self;
    return ++refs_sink;
}
static ULONG WINAPI sink_release(IDispatch *self) {
    (void)self;
    return --refs_sink;
}
static HRESULT WINAPI sink_invoke(IDispatch *self, DISPID id, REFIID iid, LCID locale, WORD flags,
                                  DISPPARAMS *params, VARIANT *result, EXCEPINFO *ex, UINT *err) {
    if (self != &sink || memcmp(iid, &zero_id, sizeof(IID)) || locale || flags != DISPATCH_METHOD ||
        !params || params->cNamedArgs || params->rgdispidNamedArgs || result || ex || err) {
        invoked = -1;
        return E_INVALIDARG;
    }
    if (id == -9 && !params->cArgs && !params->rgvarg)
        invoked |= 1;
    if (id == 17 && params->cArgs == 5 && params->rgvarg && V_VT(params->rgvarg) == VT_BOOL &&
        V_BOOL(params->rgvarg) == VARIANT_TRUE && V_VT(params->rgvarg + 1) == VT_UNKNOWN &&
        V_UNKNOWN(params->rgvarg + 1) == (IUnknown *)&sink && V_VT(params->rgvarg + 4) == VT_I4 &&
        V_I4(params->rgvarg + 4) == -42)
        invoked |= 2;
    return S_OK;
}
static IDispatchVtbl sink_vt = {
    .QueryInterface = sink_query, .AddRef = sink_add, .Release = sink_release, .Invoke = sink_invoke};
static ULONG WINAPI enum_add(IEnumConnections *self) {
    (void)self;
    return ++refs_enum;
}
static ULONG WINAPI enum_release(IEnumConnections *self) {
    (void)self;
    return --refs_enum;
}
static HRESULT WINAPI enum_next(IEnumConnections *self, ULONG n, CONNECTDATA *item, ULONG *fetched) {
    if (self != &connections || n != 1 || !item)
        return E_INVALIDARG;
    if (fetched)
        *fetched = 0;
    if (!attached || enumerated++)
        return S_FALSE;
    IDispatch_AddRef(&sink);
    item->pUnk = (IUnknown *)&sink;
    item->dwCookie = 0x98765432;
    if (fetched)
        *fetched = 1;
    return S_OK;
}
static IEnumConnectionsVtbl enum_vt = {.AddRef = enum_add, .Release = enum_release, .Next = enum_next};

static ULONG WINAPI point_add(IConnectionPoint *self) {
    (void)self;
    return ++refs_point;
}
static ULONG WINAPI point_release(IConnectionPoint *self) {
    (void)self;
    return --refs_point;
}
static HRESULT WINAPI point_get_iid(IConnectionPoint *self, IID *iid) {
    if (self != &point)
        return E_UNEXPECTED;
    *iid = dispatch_id;
    return S_OK;
}
static HRESULT WINAPI point_advise(IConnectionPoint *self, IUnknown *obj, DWORD *cookie) {
    if (self != &point || obj != (IUnknown *)&sink || attached)
        return E_INVALIDARG;
    IDispatch_AddRef(&sink);
    attached = 1;
    *cookie = 0x98765432;
    return S_OK;
}
static HRESULT WINAPI point_unadvise(IConnectionPoint *self, DWORD cookie) {
    if (self != &point || !attached || cookie != 0x98765432)
        return E_INVALIDARG;
    IDispatch_Release(&sink);
    attached = 0;
    return S_OK;
}
static HRESULT WINAPI point_enum(IConnectionPoint *self, IEnumConnections **out) {
    if (self != &point)
        return E_UNEXPECTED;
    enumerated = 0;
    *out = &connections;
    IEnumConnections_AddRef(&connections);
    return S_OK;
}
static IConnectionPointVtbl point_vt = {.AddRef = point_add,
                                        .Release = point_release,
                                        .GetConnectionInterface = point_get_iid,
                                        .Advise = point_advise,
                                        .Unadvise = point_unadvise,
                                        .EnumConnections = point_enum};

static HRESULT WINAPI container_query(IConnectionPointContainer *self, REFIID iid, void **out) {
    const Entry entries[] = {{&container_id, 0}, {NULL, 0}};
    return search(self, entries, iid, out);
}
static ULONG WINAPI container_add(IConnectionPointContainer *self) {
    (void)self;
    return ++refs_container;
}
static ULONG WINAPI container_release(IConnectionPointContainer *self) {
    (void)self;
    return --refs_container;
}
static HRESULT WINAPI container_find(IConnectionPointContainer *self, REFIID iid, IConnectionPoint **out) {
    (void)self;
    *out = NULL;
    if (memcmp(iid, &dispatch_id, sizeof(IID)))
        return E_NOINTERFACE;
    *out = &point;
    IConnectionPoint_AddRef(&point);
    return S_OK;
}
static IConnectionPointContainerVtbl container_vt = {.QueryInterface = container_query,
                                                     .AddRef = container_add,
                                                     .Release = container_release,
                                                     .FindConnectionPoint = container_find};

int main(void) {
    HMODULE dll = LoadLibraryW(L"shlwapi.dll");
    CHECK(dll);
#define ORD(num) GetProcAddress(dll, MAKEINTRESOURCEA(num))
    search = (void *)ORD(219);
    CHECK(search && (void *)search == (void *)GetProcAddress(dll, "QISearch"));
    HRESULT(WINAPI * get_window)(IUnknown *, HWND *) = (void *)ORD(172);
    CHECK(get_window && (void *)get_window == (void *)GetProcAddress(dll, "IUnknown_GetWindow"));
    Window site = {1, {&window_vt}};
    void *identity = NULL;
    CHECK(IOleWindow_QueryInterface(&site.iface, &unknown_id, &identity) == S_OK);
    CHECK(identity == &site.iface && site.refs == 2);
    CHECK(IOleWindow_Release(&site.iface) == 1);
    HWND window = NULL;
    CHECK(get_window((IUnknown *)&site.iface, &window) == S_OK);
    CHECK((uintptr_t)window == 0x123456789abc && site.refs == 1);

    HRESULT(WINAPI * connect)(IUnknown *, REFIID, BOOL, IUnknown *, DWORD *, IConnectionPoint **) =
        (void *)ORD(168);
    HRESULT(WINAPI * simple)(IConnectionPoint *, DISPID, DISPPARAMS *) = (void *)ORD(284);
    HRESULT(__cdecl * fire)(IUnknown *, REFIID, DISPID, VARIANT *, DWORD, ...) = (void *)ORD(286);
    HRESULT(__cdecl * pack)(DISPPARAMS *, VARIANT *, DWORD, ...) = (void *)ORD(282);
    CHECK(connect && simple && fire && pack && !GetProcAddress(dll, "SHPackDispParams"));
    IConnectionPointContainer container = {&container_vt};
    point.lpVtbl = &point_vt;
    sink.lpVtbl = &sink_vt;
    connections.lpVtbl = &enum_vt;
    IConnectionPoint *found = NULL;
    DWORD cookie = 0;
    CHECK(connect((IUnknown *)&sink, &dispatch_id, TRUE, (IUnknown *)&container, &cookie, &found) == S_OK);
    CHECK(cookie == 0x98765432 && found == &point && attached && refs_point == 2 && refs_sink == 2);
    CHECK(simple(found, -9, NULL) == S_OK && invoked == 1 && refs_enum == 1 && refs_sink == 2);
    VARIANT args[6];
    DISPPARAMS params;
    memset(args, 0xcc, sizeof(args));
    CHECK(pack(&params, args, 6, VT_I4, 7, VT_I4, 8, VT_I4, 9, VT_I4, 10, VT_I4, 11, VT_DISPATCH, &sink) ==
          S_OK);
    CHECK(params.cArgs == 6 && params.rgvarg == args && !params.cNamedArgs && V_DISPATCH(args) == &sink &&
          V_I4(args + 5) == 7);
    CHECK(fire((IUnknown *)&container, &dispatch_id, 17, args, 5, VT_I4, -42, VT_I4, 1, VT_I4, 2, VT_UNKNOWN,
               &sink, VT_BOOL, VARIANT_TRUE) == S_OK);
    CHECK(invoked == 3 && refs_enum == 1 && refs_sink == 2);
    CHECK(connect(NULL, &dispatch_id, FALSE, (IUnknown *)&container, &cookie, NULL) == S_OK && !attached);
    CHECK(IConnectionPoint_Release(found) == 1 && refs_container == 1 && refs_sink == 1);

    HANDLE(WINAPI * alloc)(LPCVOID, DWORD, DWORD) = (void *)ORD(7);
    void *(WINAPI * lock)(HANDLE, DWORD) = (void *)ORD(8);
    BOOL(WINAPI * unlock)(void *) = (void *)ORD(9);
    BOOL(WINAPI * dispose)(HANDLE, DWORD) = (void *)ORD(10);
    HANDLE(WINAPI * map)(HANDLE, DWORD, DWORD, DWORD, DWORD) = (void *)ORD(11);
    CHECK(alloc && lock && unlock && dispose && map && !GetProcAddress(dll, "SHMapHandle"));
    DWORD pid = GetCurrentProcessId();
    HANDLE a = alloc("abc", 3, pid), b = map(a, pid, pid, 0, 0);
    CHECK(a && b && a != b);
    char *one = lock(a, pid), *two = lock(b, pid);
    CHECK(one && two && one != two && !memcmp(one, "abc", 3));
    one[1] = 'x';
    CHECK(dispose(a, pid) && unlock(one) && dispose(b, pid));
    CHECK(!memcmp(two, "axc", 3) && unlock(two));
    SetLastError(0xdeadbeef);
    CHECK(dispose(NULL, pid) && GetLastError() == 0xdeadbeef);

    HRESULT(WINAPI * wrap)(BYTE *, DWORD, DWORD, IStream **) =
        (void *)GetProcAddress(dll, "SHCreateStreamWrapper");
    BOOL(WINAPI * empty)(IStream *) = (void *)ORD(166);
    CHECK(wrap && empty);
    BYTE *data = HeapAlloc(GetProcessHeap(), 0, 3);
    CHECK(data);
    memcpy(data, "xyz", 3);
    IStream *stream = NULL;
    CHECK(wrap(data, 3, 1, &stream) == E_INVALIDARG && !stream);
    CHECK(wrap(data, 3, 0, &stream) == S_OK && stream && !empty(stream));
    ULONG actual = 0;
    CHECK(IStream_Write(stream, "ab", 2, &actual) == S_OK && actual == 2 && !memcmp(data, "abz", 3));
    BYTE out[5] = {0};
    LARGE_INTEGER zero = {0};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IStream_Read(stream, out, 5, &actual) == S_OK && actual == 3 && !memcmp(out, "abz", 3));
    CHECK(IStream_Read(stream, out, 5, &actual) == S_OK && !actual);
    CHECK(IStream_Release(stream) == 0);
    HRESULT(WINAPI * write_list)(IStream *, void *) = (void *)ORD(17);
    HRESULT(WINAPI * read_list)(IStream *, void **) = (void *)ORD(18);
    void(WINAPI * free_list)(void *) = (void *)ORD(19);
    BOOL(WINAPI * add)(void **, const void *) = (void *)ORD(20);
    BOOL(WINAPI * remove_block)(void **, DWORD) = (void *)ORD(21);
    void *(WINAPI * find)(void *, DWORD) = (void *)ORD(22);
    CHECK(write_list && read_list && free_list && add && remove_block && find);
    CHECK(!GetProcAddress(dll, "SHAddDataBlock"));
    const BYTE raw[] = {0, 9, 0, 0, 0, 0x42, 0, 0, 0, 0xef};
    const DWORD aligned[] = {12, 0x1234, 0x4321};
    void *list = NULL;
    CHECK(add(&list, raw + 1) && add(&list, aligned));
    CHECK(find(list, ~0u) == list && find(list, 0x42) == (BYTE *)list + 8);
    CHECK(find(list, 0x1234) == (BYTE *)list + 20);
    CHECK(wrap(NULL, 0, 0, &stream) == S_OK && empty(stream));
    CHECK(write_list(stream, list) == S_OK && !empty(stream));
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    BYTE packed[25] = {0xff};
    CHECK(IStream_Read(stream, packed, sizeof(packed), &actual) == S_OK && actual == 25);
    CHECK(!memcmp(packed, raw + 1, 9) && !memcmp(packed + 9, aligned, 12) &&
          !memcmp(packed + 21, "\0\0\0", 4));
    CHECK(remove_block(&list, 0x42) && !find(list, 0x42));
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(read_list(stream, &list) == S_OK);
    CHECK(find(list, 0x42) && !memcmp(find(list, 0x42), raw + 1, 9));
    CHECK(remove_block(&list, 0x1234) && !find(list, 0x1234));
    free_list(list);
    CHECK(IStream_Release(stream) == 0);
    puts("PASS shlwapi_com");
    return 0;
}
