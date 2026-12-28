// Local class factory and file/storage activation. No registry or disk writes.
// Build with tests/os_guests/check.h. All COM callbacks are x64 guest code.
#undef _WIN32_WINNT
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <ole2.h>

typedef struct {
    void **v;
    ULONG refs;
} Mock;
static const GUID cls = {0xfadbee17, 0x3811, 0x40c7, {0xa1, 2, 3, 4, 5, 6, 7, 8}};
static const GUID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID unsupported = {0x4bad7701, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static Mock object, factory, data;
static IStorage *stg;
static __typeof__(&WriteClassStg) write_class;
static int loads, files, copies, fail_storage;
static ULONG WINAPI retain_obj(Mock *p) {
    return ++p->refs;
}
static ULONG WINAPI release_obj(Mock *p) {
    return --p->refs;
}
static HRESULT WINAPI query_obj(Mock *p, const GUID *iid, void **out) {
    *out = NULL;
    DWORD id = iid->Data1;
    if (id && !(p == &factory && id == 1) && !(p == &object && (id == 0x10a || id == 0x10b)) &&
        !(p == &data && id == 0x10e))
        return E_NOINTERFACE;
    *out = p;
    retain_obj(p);
    return S_OK;
}
static HRESULT WINAPI create_obj(Mock *p, IUnknown *outer, const GUID *iid, void **out) {
    if (p != &factory || outer)
        return E_FAIL;
    return query_obj(&object, iid, out);
}
static HRESULT WINAPI load_file(Mock *p, const WCHAR *name, DWORD mode) {
    if (p != &object || wcscmp(name, L"test.file") || mode != STGM_READWRITE)
        return E_FAIL;
    files++;
    return S_OK;
}
static HRESULT WINAPI load_storage(Mock *p, IStorage *s) {
    if (p != &object || s != stg)
        return E_FAIL;
    loads++;
    return fail_storage ? E_ACCESSDENIED : S_OK;
}
static HRESULT WINAPI copy_here(Mock *p, FORMATETC *fmt, STGMEDIUM *med) {
    if (p != &data || !fmt->cfFormat || fmt->dwAspect != DVASPECT_CONTENT || fmt->lindex != -1 ||
        fmt->tymed != TYMED_ISTORAGE || med->tymed != TYMED_ISTORAGE || med->pstg != stg ||
        med->pUnkForRelease)
        return E_FAIL;
    copies++;
    return write_class(stg, &cls);
}

#define RESOLVE(api)                                             \
    __typeof__(&api) f##api = (void *)GetProcAddress(ole, #api); \
    CHECK(f##api)
int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll"), base = LoadLibraryW(L"combase.dll");
    CHECK(ole && base);
    RESOLVE(CoInitializeEx);
    RESOLVE(CoUninitialize);
    RESOLVE(CoRegisterClassObject);
    RESOLVE(CoRevokeClassObject);
    RESOLVE(CoGetInstanceFromFile);
    RESOLVE(CoGetInstanceFromIStorage);
    RESOLVE(StgCreateDocfile);
    RESOLVE(WriteClassStg);
    RESOLVE(OleCreateFromData);
    RESOLVE(OleCreateFromDataEx);
    RESOLVE(OleCreateFromFile);
    RESOLVE(OleCreateFromFileEx);
    RESOLVE(GetRunningObjectTable);
    RESOLVE(CreateFileMoniker);
    __typeof__(&CoGetInstanceFromFile) base_file = (void *)GetProcAddress(base, "CoGetInstanceFromFile");
    __typeof__(&CoGetInstanceFromIStorage) base_storage =
        (void *)GetProcAddress(base, "CoGetInstanceFromIStorage");
    CHECK(base_file && base_storage);
    write_class = fWriteClassStg;

    void *v_obj[] = {query_obj, retain_obj, release_obj, NULL, NULL, load_file, load_storage};
    void *v_cf[] = {query_obj, retain_obj, release_obj, create_obj, NULL};
    void *v_data[] = {query_obj, retain_obj, release_obj, NULL, copy_here, NULL, NULL, NULL, NULL};
    object = (Mock){v_obj, 1};
    factory = (Mock){v_cf, 1};
    data = (Mock){v_data, 1};
    CHECK(SUCCEEDED(fCoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));
    DWORD cookie = 0;
    CHECK(fCoRegisterClassObject(&cls, (IUnknown *)&factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                 &cookie) == S_OK &&
          cookie);
    CHECK(fStgCreateDocfile(NULL, 0x1012, 0, &stg) == S_OK && stg);
    CHECK(fWriteClassStg(stg, &cls) == S_OK);
    MULTI_QI queries[2] = {{&unknown, NULL, E_FAIL}, {&unsupported, NULL, E_FAIL}};
    BYTE raw[sizeof(queries) + 2];
    memset(raw, 0xcd, sizeof(raw));
    memcpy(raw + 1, queries, sizeof(queries));
    GUID new_class = cls;
    WCHAR name[] = L"test.file";
    CHECK(fCoGetInstanceFromFile(NULL, &new_class, NULL, CLSCTX_INPROC_SERVER, STGM_READWRITE, name, 2,
                                 (MULTI_QI *)(raw + 1)) == CO_S_NOTALLINTERFACES);
    memcpy(queries, raw + 1, sizeof(queries));
    CHECK(queries[0].hr == S_OK && queries[0].pItf == (IUnknown *)&object);
    CHECK(queries[1].hr == E_NOINTERFACE && !queries[1].pItf && files == 1);
    CHECK(raw[0] == 0xcd && raw[sizeof(raw) - 1] == 0xcd);
    IUnknown_Release(queries[0].pItf);
    queries[0].pItf = NULL;
    CHECK(fCoGetInstanceFromIStorage(NULL, NULL, NULL, CLSCTX_INPROC_SERVER, stg, 1, queries) == S_OK);
    CHECK(queries[0].pItf == (IUnknown *)&object && queries[0].hr == S_OK && loads == 1);
    IUnknown_Release(queries[0].pItf);
    queries[0].pItf = NULL;
    // Each DLL exposes its own PE thunk. Both reuse the same registered object.
    CHECK(base_file(NULL, &new_class, NULL, CLSCTX_INPROC_SERVER, STGM_READWRITE, name, 2, queries) ==
          CO_S_NOTALLINTERFACES);
    CHECK(queries[0].pItf == (IUnknown *)&object && queries[0].hr == S_OK && files == 2);
    CHECK(!queries[1].pItf && queries[1].hr == E_NOINTERFACE);
    IUnknown_Release(queries[0].pItf);
    queries[0].pItf = NULL;
    CHECK(base_storage(NULL, NULL, NULL, CLSCTX_INPROC_SERVER, stg, 1, queries) == S_OK);
    CHECK(queries[0].pItf == (IUnknown *)&object && queries[0].hr == S_OK && loads == 2);
    IUnknown_Release(queries[0].pItf);
    queries[0].pItf = NULL;
    fail_storage = 1;
    CHECK(fCoGetInstanceFromIStorage(NULL, NULL, NULL, CLSCTX_INPROC_SERVER, stg, 1, queries) ==
          E_ACCESSDENIED);
    CHECK(!queries[0].pItf && queries[0].hr == E_ACCESSDENIED && object.refs == 1);
    fail_storage = 0;

    void *out = NULL;
    CHECK(fOleCreateFromData((IDataObject *)&data, &unknown, OLERENDER_NONE, NULL, NULL, stg, &out) == S_OK);
    CHECK(out == &object && copies == 1);
    IUnknown_Release((IUnknown *)out);
    CHECK(fOleCreateFromDataEx((IDataObject *)&data, &unknown, 0, OLERENDER_ASIS, 0, NULL, NULL, NULL, NULL,
                               NULL, stg, &out) == S_OK);
    CHECK(out == &object && copies == 2);
    IUnknown_Release((IUnknown *)out);

    IRunningObjectTable *rot = NULL;
    IMoniker *mon = NULL;
    DWORD reg = 0;
    CHECK(fGetRunningObjectTable(0, &rot) == S_OK && rot);
    CHECK(fCreateFileMoniker(name, &mon) == S_OK && mon);
    CHECK(IRunningObjectTable_Register(rot, ROTFLAGS_REGISTRATIONKEEPSALIVE, (IUnknown *)&data, mon, &reg) ==
          S_OK);
    CHECK(fOleCreateFromFile(&cls, name, &unknown, OLERENDER_NONE, NULL, NULL, stg, &out) == S_OK);
    CHECK(out == &object && copies == 3);
    IUnknown_Release((IUnknown *)out);
    CHECK(fOleCreateFromFileEx(&cls, name, &unknown, 0, OLERENDER_NONE, 0, NULL, NULL, NULL, NULL, NULL, stg,
                               &out) == S_OK);
    CHECK(out == &object && copies == 4 && loads == 7);
    IUnknown_Release((IUnknown *)out);
    CHECK(IRunningObjectTable_Revoke(rot, reg) == S_OK);
    IMoniker_Release(mon);
    IRunningObjectTable_Release(rot);
    IStorage_Release(stg);
    CHECK(fCoRevokeClassObject(cookie) == S_OK);
    CHECK(factory.refs == 1 && object.refs == 1 && data.refs == 1);
    fCoUninitialize();
    CHECK(FreeLibrary(base) && FreeLibrary(ole));
    puts("PASS ole_activation");
    return 0;
}
