// File-backed asynchronous storage. All data comes from an in-memory CFB.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <ocidl.h>

static const GUID notify = {0xa9d758a0, 0x4617, 0x11cf, {0x95, 0xfc, 0, 0xaa, 0, 0x68, 0x0d, 0xb4}};
static const GUID cpc = {0xb196b284, 0xbab4, 0x101a, {0xb6, 0x9c, 0, 0xaa, 0, 0x34, 0x1d, 7}};
static const GUID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
typedef struct {
    IProgressNotify iface;
    ULONG refs, calls;
    HRESULT decision;
    BOOL wants_owner;
} Listener;
static BYTE packet[65536];
static DWORD length;
static int callback_error;
static ULONG WINAPI addref(IProgressNotify *p) {
    return ++((Listener *)p)->refs;
}
static ULONG WINAPI release(IProgressNotify *p) {
    return --((Listener *)p)->refs;
}
static HRESULT WINAPI query(IProgressNotify *p, REFIID id, void **out) {
    *out = NULL;
    if (memcmp(id, &notify, 16) && memcmp(id, &unknown, 16))
        return E_NOINTERFACE;
    *out = p;
    addref(p);
    return S_OK;
}
static HRESULT WINAPI progress(IProgressNotify *p, DWORD current, DWORD maximum, BOOL accurate, BOOL owner) {
    Listener *item = (Listener *)p;
    if (current != 5 || maximum != length || !accurate || owner != item->wants_owner)
        callback_error = 1;
    item->calls++;
    return item->decision;
}
static IProgressNotifyVtbl methods = {query, addref, release, progress};
static int fixture(HMODULE ole) {
    __typeof__(&CreateILockBytesOnHGlobal) make = (void *)GetProcAddress(ole, "CreateILockBytesOnHGlobal");
    __typeof__(&StgCreateDocfileOnILockBytes) create =
        (void *)GetProcAddress(ole, "StgCreateDocfileOnILockBytes");
    CHECK(make && create);
    DWORD mode = STGM_CREATE | STGM_SHARE_EXCLUSIVE | STGM_READWRITE;
    ILockBytes *bytes = NULL;
    IStorage *root = NULL, *child = NULL;
    IStream *stream = NULL;
    CHECK(make(NULL, TRUE, &bytes) == S_OK);
    CHECK(create(bytes, mode, 0, &root) == S_OK);
    CHECK(IStorage_CreateStorage(root, L"Data", mode, 0, 0, &child) == S_OK);
    CHECK(IStorage_CreateStream(child, L"Alpha", mode, 0, 0, &stream) == S_OK);
    ULONG done = 0;
    CHECK(IStream_Write(stream, "abcdef", 6, &done) == S_OK && done == 6);
    IStream_Release(stream);
    CHECK(IStorage_Commit(child, STGC_DEFAULT) == S_OK);
    IStorage_Release(child);
    CHECK(IStorage_Commit(root, STGC_DEFAULT) == S_OK);
    IStorage_Release(root);
    STATSTG info;
    CHECK(ILockBytes_Stat(bytes, &info, STATFLAG_NONAME) == S_OK);
    CHECK(info.cbSize.QuadPart > 512 && info.cbSize.QuadPart <= sizeof(packet));
    length = (DWORD)info.cbSize.QuadPart;
    ULARGE_INTEGER zero = {.QuadPart = 0};
    CHECK(ILockBytes_ReadAt(bytes, zero, packet, length, &done) == S_OK && done == length);
    CHECK(ILockBytes_Release(bytes) == 0);
    return 0;
}
static int point(IUnknown *root, IConnectionPoint **out) {
    IConnectionPointContainer *container = NULL;
    CHECK(IUnknown_QueryInterface(root, &cpc, (void **)&container) == S_OK);
    CHECK(IConnectionPointContainer_FindConnectionPoint(container, &notify, out) == S_OK);
    IEnumConnectionPoints *items = NULL;
    IConnectionPoint *first = NULL;
    CHECK(IConnectionPointContainer_EnumConnectionPoints(container, &items) == S_OK);
    CHECK(IEnumConnectionPoints_Next(items, 1, &first, NULL) == S_OK && first == *out);
    IConnectionPoint_Release(first);
    IEnumConnectionPoints_Release(items);
    IConnectionPointContainer_Release(container);
    return 0;
}
static int check_storage(IStorage *root, DWORD cookie, Listener *owner) {
    IStorage *child = NULL;
    IStream *stream = NULL, *clone = NULL;
    const DWORD mode = STGM_READ | STGM_SHARE_EXCLUSIVE;
    CHECK(IStorage_OpenStorage(root, L"Data", NULL, mode, NULL, 0, &child) == S_OK);
    CHECK(IStorage_OpenStream(child, L"Alpha", NULL, mode, 0, &stream) == S_OK);
    CHECK(IStorage_OpenStream(child, L"Alpha", NULL, mode | STGM_WRITE, 0, &clone) == STG_E_ACCESSDENIED &&
          !clone);
    IStorage_Release(child);
    STATSTG st;
    CHECK(IStream_Stat(stream, &st, STATFLAG_NONAME) == S_OK && st.grfMode == mode &&
          st.cbSize.QuadPart == 6);
    char bytes[8] = {0};
    ULONG done = 0;
    CHECK(IStream_Read(stream, bytes, 3, &done) == S_OK && done == 3 && !strcmp(bytes, "abc"));
    CHECK(IStream_Clone(stream, &clone) == S_OK);
    CHECK(IStream_Write(clone, "xx", 2, &done) == STG_E_ACCESSDENIED && !done);
    CHECK(IStream_Read(clone, bytes, 3, &done) == S_OK && done == 3 && !strcmp(bytes, "def"));
    IStream_Release(clone);
    IConnectionPoint *cp = NULL;
    CHECK(point((IUnknown *)stream, &cp) == 0);
    IEnumConnections *all = NULL;
    CHECK(IConnectionPoint_EnumConnections(cp, &all) == S_OK);
    CONNECTDATA data;
    if (owner) {
        CHECK(IEnumConnections_Next(all, 1, &data, NULL) == S_OK && data.dwCookie == cookie);
        CHECK((void *)data.pUnk == (void *)owner);
        IUnknown_Release(data.pUnk);
    } else {
        CHECK(IEnumConnections_Next(all, 1, &data, NULL) == S_FALSE);
    }
    IEnumConnections_Release(all);
    IConnectionPoint_Release(cp);
    IStream_Release(stream);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole && fixture(ole) == 0);
    __typeof__(&StgGetIFillLockBytesOnFile) file = (void *)GetProcAddress(ole, "StgGetIFillLockBytesOnFile");
    __typeof__(&StgOpenAsyncDocfileOnIFillLockBytes) open_async =
        (void *)GetProcAddress(ole, "StgOpenAsyncDocfileOnIFillLockBytes");
    CHECK(file && open_async);
    const WCHAR *dir = L"C:\\ole_async_probe", *name = L"C:\\ole_async_probe\\guest.dat";
    CHECK(CreateDirectoryW(dir, NULL));
    HANDLE h = CreateFileW(name, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));
    IFillLockBytes *writer = NULL;
    CHECK(file(name, &writer) == S_OK);
    ULARGE_INTEGER expected = {.QuadPart = length};
    CHECK(IFillLockBytes_SetFillSize(writer, expected) == S_OK);
    ULONG done;
    CHECK(IFillLockBytes_FillAppend(writer, packet, 5, &done) == S_OK && done == 5);
    const DWORD mode = STGM_READ | STGM_SHARE_EXCLUSIVE;
    IStorage *root = NULL, *other = NULL;
    CHECK(open_async(writer, mode | STGM_READWRITE, 0, &root) == STG_E_ACCESSDENIED && !root);
    CHECK(open_async(writer, mode, 2, &root) == E_INVALIDARG && !root);
    CHECK(open_async(writer, mode, ASYNC_MODE_DEFAULT, &other) == S_OK);
    CHECK(open_async(writer, mode, ASYNC_MODE_COMPATIBILITY, &root) == S_OK);
    IConnectionPoint *cp = NULL, *cp2 = NULL;
    CHECK(point((IUnknown *)root, &cp) == 0);
    CHECK(point((IUnknown *)other, &cp2) == 0);
    Listener a = {{&methods}, 1, 0, STG_S_MONITORING, TRUE};
    Listener b = {{&methods}, 1, 0, E_PENDING, TRUE};
    Listener c = {{&methods}, 1, 0, E_FAIL, FALSE};
    DWORD ca, cb, cc, extra;
    CHECK(IConnectionPoint_Advise(cp, (IUnknown *)&a, &ca) == S_OK && ca);
    CHECK(IConnectionPoint_Advise(cp, (IUnknown *)&b, &cb) == S_OK && cb != ca);
    CHECK(IConnectionPoint_Advise(cp, (IUnknown *)&c, &cc) == S_OK && cc != cb);
    CHECK(IConnectionPoint_Advise(cp2, (IUnknown *)&b, &extra) == S_OK);
    IStorage *child = (void *)1;
    CHECK(IStorage_OpenStorage(root, L"Data", NULL, mode, NULL, 0, &child) == E_PENDING && !child);
    CHECK(!callback_error && a.calls == 1 && b.calls == 1 && c.calls == 1);
    CHECK(IFillLockBytes_FillAppend(writer, packet + 5, length - 5, &done) == S_OK && done == length - 5);
    CHECK(IFillLockBytes_Terminate(writer, FALSE) == S_OK);
    IFillLockBytes_Release(writer);
    CHECK(check_storage(root, ca, &a) == 0);
    CHECK(check_storage(other, 0, NULL) == 0);
    CHECK(IConnectionPoint_Unadvise(cp, ca) == S_OK);
    CHECK(FAILED(IConnectionPoint_Unadvise(cp, ca)));
    IConnectionPoint_Release(cp);
    IConnectionPoint_Release(cp2);
    CHECK(IStorage_Release(other) == 0 && IStorage_Release(root) == 0);
    CHECK(a.refs == 1 && b.refs == 1 && c.refs == 1);
    CHECK(DeleteFileW(name) && RemoveDirectoryW(dir));
    puts("PASS ole_async");
    return 0;
}
