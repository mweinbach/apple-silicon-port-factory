// Self-contained x64 guest. The class registration and storage are in-memory.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>
typedef struct {
    void **table;
    ULONG refs;
} Obj;
static const GUID cls = {0x10ad1549, 0x95a9, 0x4edd, {0xb4, 2, 3, 4, 5, 6, 7, 8}};
static const GUID unk = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static IStorage *storage;
static Obj object, cache, data, sink, runner, factory;
static int created, runs, caches, advises, revoked, fail;
static ULONG WINAPI retain(Obj *p) {
    return ++p->refs;
}
static ULONG WINAPI release(Obj *p) {
    return --p->refs;
}
static HRESULT WINAPI query(Obj *p, const GUID *iid, void **output) {
    *output = NULL;
    Obj *q = NULL;
    if (!iid->Data1)
        q = p;
    else if (p == &factory && iid->Data1 == 1)
        q = p;
    else if (p == &object) {
        switch (iid->Data1) {
        case 0x10a:
            q = p;
            break; // IPersistStorage
        case 0x10e:
            q = &data;
            break;
        case 0x11e:
            q = &cache;
            break;
        case 0x126:
            q = &runner;
            break;
        }
    }
    if (!q)
        return E_NOINTERFACE;
    *output = q;
    retain(q);
    return S_OK;
}
static HRESULT WINAPI construct(Obj *p, IUnknown *outer, const GUID *iid, void **out) {
    if (p != &factory || outer)
        return E_INVALIDARG;
    return query(&object, iid, out);
}
static HRESULT WINAPI init(Obj *p, IStorage *dest) {
    if (p != &object || dest != storage)
        return E_FAIL;
    created++;
    return S_OK;
}
static HRESULT WINAPI run(Obj *p, IBindCtx *ctx) {
    if (p != &runner || ctx || created <= runs)
        return E_FAIL;
    runs++;
    return S_OK;
}
static HRESULT WINAPI cache_fmt(Obj *p, FORMATETC *format, DWORD flags, DWORD *cookie) {
    if (p != &cache || !cookie || format->cfFormat != 42 + caches || flags != (caches ? 1 : 2) ||
        format->lindex != -1)
        return E_FAIL;
    caches++;
    *cookie = 500 + format->cfFormat;
    return S_OK;
}
static HRESULT WINAPI advise(Obj *p, FORMATETC *fmt, DWORD flags, IAdviseSink *ptr, DWORD *cookie) {
    if (p != &data || ptr != (IAdviseSink *)&sink || !cookie || flags != (fmt->cfFormat == 42 ? 2 : 1))
        return E_FAIL;
    if (fail && fmt->cfFormat == 43)
        return E_ACCESSDENIED;
    advises++;
    *cookie = 1000 + fmt->cfFormat;
    return S_OK;
}
static HRESULT WINAPI unadvise(Obj *p, DWORD cookie) {
    if (p != &data || cookie != 1042)
        return E_FAIL;
    revoked++;
    return S_OK;
}
#define PROC(api)                                                \
    __typeof__(&api) f##api = (void *)GetProcAddress(ole, #api); \
    CHECK(f##api)
int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    PROC(CoInitializeEx);
    PROC(CoUninitialize);
    PROC(CoRegisterClassObject);
    PROC(CoRevokeClassObject);
    PROC(StgCreateDocfile);
    PROC(ReadClassStg);
    PROC(OleCreateEx);
    void *cf[] = {query, retain, release, construct, NULL};
    void *obj[] = {query, retain, release, NULL, NULL, init};
    void *adv[] = {query, retain, release, NULL, NULL, NULL, NULL, NULL, NULL, advise, unadvise};
    void *c[] = {query, retain, release, cache_fmt};
    void *r[] = {query, retain, release, NULL, run};
    void *s[] = {query, retain, release};
    object = (Obj){obj, 1};
    factory = (Obj){cf, 1};
    cache = (Obj){c, 1};
    runner = (Obj){r, 1};
    data = (Obj){adv, 1};
    sink = (Obj){s, 1};
    CHECK(SUCCEEDED(fCoInitializeEx(NULL, 2)));
    CHECK(fStgCreateDocfile(NULL, 0x1012, 0, &storage) == S_OK && storage);
    DWORD reg;
    CHECK(fCoRegisterClassObject(&cls, (IUnknown *)&factory, 1, 1, &reg) == S_OK);
    void *out = NULL;
    FORMATETC formats[2] = {{42, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
                            {43, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL}};
    DWORD flags[2] = {ADVF_PRIMEFIRST, ADVF_NODATA}, cookies[2];
    BYTE bytes[10];
    memset(bytes, 0xfb, sizeof(bytes));
    CHECK(fOleCreateEx(&cls, &unk, OLECREATE_LEAVERUNNING, OLERENDER_FORMAT, 2, flags, formats, NULL,
                       (DWORD *)(bytes + 1), NULL, storage, &out) == E_INVALIDARG);
    CHECK(!out && !created && !runs && !caches && bytes[1] == 0xfb && bytes[8] == 0xfb);
    CHECK(fOleCreateEx(&cls, &unk, 0, OLERENDER_DRAW, 2, flags, formats, NULL, NULL, NULL, storage, &out) ==
          E_INVALIDARG);
    CHECK(!out && !created && !runs && !caches);
    CHECK(fOleCreateEx(&cls, &unk, OLECREATE_LEAVERUNNING, OLERENDER_FORMAT, 2, flags, formats, NULL, NULL,
                       NULL, storage, &out) == S_OK);
    CHECK(out == &object && created == 1 && runs == 1 && caches == 2 && advises == 0);
    IUnknown_Release((IUnknown *)out);
    GUID got;
    CHECK(fReadClassStg(storage, &got) == S_OK && !memcmp(&got, &cls, sizeof(cls)));
    CHECK(fOleCreateEx(&cls, &unk, 0, OLERENDER_FORMAT, 2, flags, formats, (IAdviseSink *)&sink,
                       (DWORD *)(bytes + 1), NULL, storage, &out) == S_OK);
    memcpy(cookies, bytes + 1, sizeof(cookies));
    CHECK(bytes[0] == 0xfb && bytes[9] == 0xfb);
    CHECK(out == &object && advises == 2 && caches == 2 && cookies[0] == 1042 && cookies[1] == 1043);
    IUnknown_Release((IUnknown *)out);
    fail = 1;
    CHECK(fOleCreateEx(&cls, &unk, 0, OLERENDER_FORMAT, 2, flags, formats, (IAdviseSink *)&sink, cookies,
                       NULL, storage, &out) == E_ACCESSDENIED);
    CHECK(!out && !cookies[0] && !cookies[1] && advises == 3 && revoked == 1);
    CHECK(fOleCreateEx(&cls, &unk, 0, OLERENDER_FORMAT, 0, NULL, NULL, NULL, NULL, NULL, storage, &out) ==
          E_INVALIDARG);
    CHECK(!out && created == 3);
    CHECK(fCoRevokeClassObject(reg) == S_OK);
    CHECK(factory.refs == 1 && object.refs == 1 && data.refs == 1 && cache.refs == 1 && runner.refs == 1);
    IStorage_Release(storage);
    fCoUninitialize();
    CHECK(FreeLibrary(ole));
    puts("PASS ole_createex");
    return 0;
}
