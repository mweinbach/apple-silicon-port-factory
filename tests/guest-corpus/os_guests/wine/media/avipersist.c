/* Local in-process class, guest-owned temporary files, no device or clipboard. */
#undef _WIN32_WINNT
#include "check.h"
#include <vfw.h>
#define IMPORT(dll, f)                                             \
    __typeof__(&f) p##f = (__typeof__(&f))GetProcAddress(dll, #f); \
    CHECK(p##f)
_Static_assert(sizeof(AVIFILEINFOW) == 172 && sizeof(AVIFILEINFOA) == 108, "file headers");

static const IID ipersist_file = {0x10b, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const CLSID clsid = {0xd8bd46c0, 0xf66b, 0x492b, {0xb4, 0x2e, 0x2a, 0xcc, 0x7a, 0x7b, 0xeb, 0x6e}};
static const IID *file_iid;
static IAVIFile file;
static IPersistFile persist;
static PAVISTREAM source;
static ULONG refs, factories;

static HRESULT WINAPI query(IAVIFile *obj, REFIID iid, void **out) {
    (void)obj;
    *out = NULL;
    if (!memcmp(iid, &ipersist_file, sizeof(*iid)))
        *out = &persist;
    else if (!iid->Data1 || !memcmp(iid, file_iid, sizeof(*iid)))
        *out = &file;
    else
        return E_NOINTERFACE;
    ++refs;
    return S_OK;
}
static ULONG WINAPI retain(IAVIFile *obj) {
    (void)obj;
    return ++refs;
}
static ULONG WINAPI release(IAVIFile *obj) {
    (void)obj;
    return --refs;
}
static HRESULT WINAPI describe(IAVIFile *obj, AVIFILEINFOW *out, LONG size) {
    (void)obj;
    if (size < (LONG)sizeof(*out))
        return AVIERR_BADSIZE;
    AVIFILEINFOW info = {0};
    info.dwStreams = 1;
    memcpy(info.szFileType, L"custom file", sizeof(L"custom file"));
    memcpy(out, &info, sizeof(info));
    return S_OK;
}
static HRESULT WINAPI lookup(IAVIFile *obj, PAVISTREAM *out, DWORD kind, LONG index) {
    (void)obj;
    *out = NULL;
    if (kind != streamtypeVIDEO || index != 0)
        return AVIERR_NODATA;
    *out = source;
    source->lpVtbl->AddRef(source);
    return S_OK;
}
static HRESULT WINAPI create_stream(IAVIFile *obj, PAVISTREAM *out, AVISTREAMINFOW *info) {
    if (info->dwLength != 4 || wcscmp(info->szName, L"test"))
        return AVIERR_BADFORMAT;
    return lookup(obj, out, info->fccType, 0);
}
static IAVIFileVtbl file_vt = {.QueryInterface = query,
                               .AddRef = retain,
                               .Release = release,
                               .Info = describe,
                               .GetStream = lookup,
                               .CreateStream = create_stream};
static IAVIFile file = {&file_vt};

static HRESULT WINAPI persist_qi(IPersistFile *p, REFIID iid, void **out) {
    (void)p;
    return query(&file, iid, out);
}
static ULONG WINAPI persist_add(IPersistFile *p) {
    (void)p;
    return ++refs;
}
static ULONG WINAPI persist_release(IPersistFile *p) {
    (void)p;
    return --refs;
}
static HRESULT WINAPI identify(IPersistFile *p, CLSID *out) {
    (void)p;
    *out = clsid;
    return S_OK;
}
static HRESULT WINAPI load_file(IPersistFile *p, LPCOLESTR name, DWORD flags) {
    (void)p;
    if (wcscmp(name, L"input.virtual"))
        return AVIERR_FILEOPEN;
    return (flags & OF_CREATE) && !(flags & OF_WRITE) ? AVIERR_BADFLAGS : S_OK;
}
static IPersistFileVtbl persist_vt = {.QueryInterface = persist_qi,
                                      .AddRef = persist_add,
                                      .Release = persist_release,
                                      .GetClassID = identify,
                                      .Load = load_file};
static IPersistFile persist = {&persist_vt};

static HRESULT WINAPI factory_qi(IClassFactory *f, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 > 1)
        return E_NOINTERFACE;
    *out = f;
    ++factories;
    return S_OK;
}
static ULONG WINAPI factory_add(IClassFactory *f) {
    (void)f;
    return ++factories;
}
static ULONG WINAPI factory_release(IClassFactory *f) {
    (void)f;
    return --factories;
}
static HRESULT WINAPI construct(IClassFactory *f, IUnknown *outer, REFIID iid, void **out) {
    (void)f;
    return outer ? CLASS_E_NOAGGREGATION : query(&file, iid, out);
}
static IClassFactoryVtbl factory_vt = {.QueryInterface = factory_qi,
                                       .AddRef = factory_add,
                                       .Release = factory_release,
                                       .CreateInstance = construct};
static IClassFactory factory = {&factory_vt};

int main(void) {
    HMODULE avi = LoadLibraryA("avifil32.dll"), ole = LoadLibraryA("ole32.dll");
    CHECK(avi && ole);
    IMPORT(ole, CoTaskMemFree);
    IMPORT(ole, CoRegisterClassObject);
    IMPORT(ole, CoRevokeClassObject);
    IMPORT(avi, AVIFileOpenA);
    IMPORT(avi, AVIFileOpenW);
    IMPORT(avi, AVIFileInfoA);
    IMPORT(avi, AVIFileCreateStreamA);
    IMPORT(avi, CreateEditableStream);
    file_iid = (const IID *)GetProcAddress(avi, "IID_IAVIFile");
    CHECK(file_iid && file_iid->Data1 == 0x20020);
    WCHAR dir[MAX_PATH], first[MAX_PATH], next[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir));
    CHECK(GetTempFileNameW(dir, L"per", 0, first) && GetTempFileNameW(dir, L"avi", 0, next));
    PAVIFILE h = NULL;
    IPersistFile *p = NULL;
    CHECK(pAVIFileOpenW(&h, first, OF_CREATE, NULL) == S_OK);
    CHECK(h->lpVtbl->QueryInterface(h, &ipersist_file, (void **)&p) == S_OK && p);
    CLSID classid = {0};
    CHECK(p->lpVtbl->GetClassID(p, &classid) == S_OK && classid.Data1 == 0x20000);
    LPOLESTR name = NULL;
    CHECK(p->lpVtbl->GetCurFile(p, &name) == S_OK && name && !wcscmp(name, first));
    pCoTaskMemFree(name);
    CHECK(p->lpVtbl->IsDirty(p) == S_OK);
    CHECK(p->lpVtbl->Save(p, NULL, FALSE) == S_OK && p->lpVtbl->IsDirty(p) == S_FALSE);
    DWORD tag = mmioFOURCC('n', 'o', 't', 'e');
    CHECK(h->lpVtbl->WriteData(h, tag, "odd", 3) == AVIERR_READONLY);
    CHECK(p->lpVtbl->SaveCompleted(p, NULL) == S_OK);
    CHECK(h->lpVtbl->WriteData(h, tag, "odd", 3) == S_OK && p->lpVtbl->IsDirty(p) == S_OK);
    CHECK(p->lpVtbl->Save(p, next, TRUE) == S_OK && p->lpVtbl->IsDirty(p) == S_FALSE);
    CHECK(p->lpVtbl->GetCurFile(p, &name) == S_OK && name && !wcscmp(name, next));
    pCoTaskMemFree(name);
    CHECK(p->lpVtbl->SaveCompleted(p, next) == S_OK);
    CHECK(h->lpVtbl->Release(h) == 1 && p->lpVtbl->Release(p) == 0);
    CHECK(pAVIFileOpenW(&h, next, OF_PARSE, NULL) == S_OK);
    LONG length = 3;
    BYTE bytes[4] = {0};
    CHECK(h->lpVtbl->ReadData(h, tag, bytes, &length) == S_OK && !memcmp(bytes, "odd", 4));
    CHECK(h->lpVtbl->Release(h) == 0 && DeleteFileW(first) && DeleteFileW(next));

    DWORD cookie = 0;
    CLSID id = clsid;
    CHECK(pCreateEditableStream(&source, NULL) == S_OK);
    CHECK(pCoRegisterClassObject(&id, (IUnknown *)&factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                 &cookie) == S_OK);
    CHECK(cookie && factories == 1);
    CHECK(pAVIFileOpenA(&h, "bad.virtual", OF_CREATE, &id) == AVIERR_FILEOPEN && !h && !refs);
    CHECK(pAVIFileOpenA(&h, "input.virtual", OF_CREATE, &id) == S_OK && h && refs == 1);
    CHECK(pCoRevokeClassObject(cookie) == S_OK && !factories);
    CHECK(h->lpVtbl->QueryInterface(h, &ipersist_file, (void **)&p) == S_OK && p);
    CHECK(p->lpVtbl->GetClassID(p, &classid) == S_OK && !memcmp(&classid, &id, sizeof(id)));
    CHECK(p->lpVtbl->Release(p) == 1);
    AVIFILEINFOA header;
    CHECK(pAVIFileInfoA(h, &header, sizeof(header)) == S_OK && header.dwStreams == 1 &&
          !strcmp(header.szFileType, "custom file"));
    PAVISTREAM s = NULL;
    CHECK(h->lpVtbl->GetStream(h, &s, streamtypeVIDEO, 1) == AVIERR_NODATA && !s);
    CHECK(h->lpVtbl->GetStream(h, &s, streamtypeVIDEO, 0) == S_OK && s == source);
    CHECK(s->lpVtbl->Release(s) == 1);
    AVISTREAMINFOA info = {0};
    info.fccType = streamtypeVIDEO;
    info.dwLength = 4;
    memcpy(info.szName, "test", 5);
    CHECK(pAVIFileCreateStreamA(h, &s, &info) == S_OK && s == source);
    CHECK(h->lpVtbl->Release(h) == 0 && !refs);
    CHECK(s->lpVtbl->Release(s) == 1 && source->lpVtbl->Release(source) == 0);
    puts("avipersist Win64 OK");
    puts("PASS avipersist");
    return 0;
}
